use integration_test::actions::{AddCollection, NewNode, Request};
use integration_test::m;
use integration_test::test_case::TestCase;
use integration_test::ClientType;
use serde_json::{json, Value};

#[test]
#[mantra_macros::req_test("defra.node.vector_cache_reclamation")]
fn a_hot_index_reclaims_room_from_an_older_cold_index() {
    const DOCUMENTS: usize = 1_024;
    // Room for one compact code table and the hot search's working set
    // after eviction, with little spare room once the older table loads.
    const BUDGET: u64 = 36_900;

    let documents = (0..DOCUMENTS)
        .map(|i| format!("{{title: \"n{i}\", embedding: [{i}, 1, 0, 0]}}"))
        .collect::<Vec<_>>()
        .join(", ");
    let create = |name: &str| AddCollection {
        sdl: format!(
            "type {name} {{
                title: String
                embedding: [Float32!] @index(vector: {{
                    dimensions: 4,
                    diskann: {{metric: COSINE, R: 8, m: 2, lSearch: 24, residentCodes: true}}
                }})
            }}"
        )
        .into(),
        ..Default::default()
    };
    let populate = |name: &str| Request {
        request: format!("mutation {{ add_{name}(input: [{documents}]) {{ title }} }}").into(),
        expected_data: json!({
            format!("add_{name}"): (0..DOCUMENTS)
                .map(|i| json!({ "title": format!("n{i}") }))
                .collect::<Vec<_>>()
        }),
        ..Default::default()
    };
    let search = |name: &str, explain| {
        format!(
            "query {} {{ {name}(limit: 5, order: {{_alias: {{sim: DESC}}}}) {{
            title sim: SIMILARITY(embedding: {{vector: [0, 1, 0, 0]}})
        }} }}",
            if explain {
                "@explain(type: execute)"
            } else {
                ""
            }
        )
    };
    let hits = |name: &str| Request {
        request: search(name, false).into(),
        expected_data: json!({
            name: (0..5)
                .map(|i| json!({
                    "title": format!("n{i}"),
                    "sim": m::similarity_score("COSINE", json!([i, 1, 0, 0]), json!([0, 1, 0, 0])),
                }))
                .collect::<Vec<_>>()
        }),
        ..Default::default()
    };
    let high_reads =
        || m::explain_scan(json!({ "indexFetches": m::at_least(100), "docFetches": 5 }));
    let reads = |expected_data: Value| Request {
        request: search("Hot", true).into(),
        expected_data,
        ..Default::default()
    };
    let mut actions = vec![
        NewNode {
            vector_memory_budget: Some(BUDGET),
            ..Default::default()
        }
        .into(),
        create("Cold").into(),
        populate("Cold").into(),
        hits("Cold").into(),
        create("Hot").into(),
        populate("Hot").into(),
        hits("Hot").into(),
        reads(high_reads()).into(),
    ];
    actions.extend((0..20).map(|_| hits("Hot").into()));
    actions.extend([
        reads(m::all(json!([
            m::explain_scan(json!({ "docFetches": 5 })),
            m::not(high_reads()),
        ])))
        .into(),
        hits("Cold").into(),
    ]);
    TestCase {
        id: integration_test::scenario_id!(),
        actions,
        client_types: Some(&[ClientType::InProcess, ClientType::RustHttp, ClientType::Cli]),
        ..Default::default()
    }
    .execute();
}
