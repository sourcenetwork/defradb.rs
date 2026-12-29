use integration_test::actions::{AddCollection, AddDoc, Request};
use integration_test::m;
use integration_test::test_case::TestCase;
use integration_test::ClientType;
use serde_json::json;

fn unused_index(reason: &str) -> serde_json::Value {
    json!({"warnings": [{
        "code": "VECTOR_INDEX_UNUSED",
        "detail": {"field": "embedding", "reason": reason},
        "message": "similarity query on field 'embedding' did not use the vector index"
    }]})
}

#[test]
#[mantra_macros::req_test("defra.query.simple.similarity.global_aggregate")]
fn a_page_limits_global_results_not_their_inputs() {
    // Go does not support flat vector indexes.
    let mut case = TestCase {
        id: integration_test::scenario_id!(),
        client_types: Some(&[ClientType::InProcess, ClientType::RustHttp, ClientType::Cli]),
        actions: vec![AddCollection {
            sdl: r#"
                type Plain { amount: Int embedding: [Float32!] }
                type Indexed {
                    amount: Int
                    embedding: [Float32!] @index(vector: {dimensions: 2, flat: {metric: COSINE}})
                }
            "#
            .into(),
            ..Default::default()
        }
        .into()],
        ..Default::default()
    };
    for collection in ["Plain", "Indexed"] {
        case.actions.push(
            AddDoc {
                collection: collection.into(),
                docs: Some(vec![
                    json!({"amount":10,"embedding":[1,0]}),
                    json!({"amount":20,"embedding":[1,1]}),
                    json!({"amount":30,"embedding":[0,1]}),
                ]),
                ..Default::default()
            }
            .into(),
        );
        for (fields, row) in [
            ("", json!({"amount":10,"s":1.0})),
            (
                "n: COUNT(embedding: {})",
                json!({"amount":10,"s":1.0,"n":2}),
            ),
            (
                "total: SUM(field: amount)",
                json!({"amount":null,"s":null,"total":60}),
            ),
            (
                "total: SUM(field: amount) n: COUNT(field: amount)",
                json!({"amount":10,"s":1.0,"total":60,"n":3}),
            ),
        ] {
            let expected_extensions = if collection == "Indexed" && fields.contains("SUM") {
                unused_index("globalAggregate")
            } else {
                m::any_of(json!([null, {}]))
            };
            let request = Request {
                request: format!("{{ {collection}(order: {{_alias: {{s: DESC}}}}, limit: 1) {{ amount s: SIMILARITY(embedding: {{vector: [1, 0]}}) {fields} }} }}").into(),
                expected_data: json!({(collection): [row]}),
                expected_extensions,
                ..Default::default()
            };
            case.actions.push(request.into());
        }
    }
    for (order, options, reason) in [
        ("DESC", "", "noLimit"),
        ("DESC", ", limit: 1, showDeleted: true", "showDeleted"),
        ("ASC", ", limit: 1", "notOrderedBySimilarityDesc"),
    ] {
        let request = Request {
            request: format!("{{ Indexed(order: {{_alias: {{s: {order}}}}}{options}) {{ amount s: SIMILARITY(embedding: {{vector: [1, 0]}}) total: SUM(field: amount) }} }}").into(),
            expected_data: json!({"Indexed": [{"amount":null,"s":null,"total":60}]}),
            expected_extensions: unused_index(reason),
            ..Default::default()
        };
        case.actions.push(request.into());
    }
    case.execute();
}
