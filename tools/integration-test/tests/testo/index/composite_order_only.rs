use integration_test::actions::{AddCollection, AddDoc, CompiledQueryReport, NewNode, Request};
use integration_test::m;
use integration_test::test_case::TestCase;
use integration_test::ClientType;
use serde_json::json;

#[test]
#[mantra_macros::req_test("go.index.order.composite")]
fn order_only_scans_forward_and_backward_but_sorts_a_partial_match() {
    order_case(TestCase {
        id: integration_test::scenario_id!(),
        ..Default::default()
    })
    .execute();
}

#[test]
#[mantra_macros::req_test("go.index.order.composite")]
fn order_only_with_compiled_queries_off() {
    order_case(TestCase {
        id: integration_test::scenario_id!(),
        client_types: Some(&[ClientType::InProcess, ClientType::RustHttp, ClientType::Cli]),
        actions: vec![NewNode {
            compiled_queries: Some(false),
            ..Default::default()
        }
        .into()],
        ..Default::default()
    })
    .execute();
}

#[test]
#[mantra_macros::req_test("go.index.order.composite")]
fn compiled_queries_answer_all_three_orders() {
    let mut case = order_case(TestCase {
        id: integration_test::scenario_id!(),
        client_types: Some(&[ClientType::InProcess]),
        ..Default::default()
    });
    // Explain uses Volcano even when the compiled engine answers the data queries.
    case.actions.push(
        CompiledQueryReport {
            expected_data: m::object(json!({ "enabled": true, "answered": 3 })),
            ..Default::default()
        }
        .into(),
    );
    case.execute();
}

fn order_case(mut case: TestCase) -> TestCase {
    case.actions.push(
        AddCollection {
            sdl:
                r#"type User @index(includes: [{field: "name"}, {field: "age", direction: DESC}]) {
                name: String
                age: Int
            }"#
                .into(),
            ..Default::default()
        }
        .into(),
    );
    let alan = ("Alan", 29);
    let young = ("Alice", 22);
    let middle = ("Alice", 24);
    let oldest = ("Alice", 38);
    for (name, age) in [alan, young, oldest, middle] {
        case.actions.push(
            AddDoc {
                collection: "User".into(),
                doc_map: Some(json!({ "name": name, "age": age })),
                ..Default::default()
            }
            .into(),
        );
    }

    for (order, expected, fetches) in [
        (
            "[{name: ASC}, {age: DESC}]",
            [alan, oldest, middle, young],
            4,
        ),
        (
            "[{name: DESC}, {age: ASC}]",
            [young, middle, oldest, alan],
            4,
        ),
        (
            "[{name: ASC}, {age: ASC}]",
            [alan, young, middle, oldest],
            0,
        ),
    ] {
        let selection = format!("{{ User(order: {order}) {{ name age }} }}");
        let select = json!({ "selectNode": { "scanNode": {} } });
        let top = if fetches == 0 {
            json!({ "orderNode": select })
        } else {
            select
        };
        case.actions.push(
            Request {
                request: format!("query {selection}").into(),
                expected_data: json!({
                    "User": expected.map(|(name, age)| json!({ "name": name, "age": age }))
                }),
                ..Default::default()
            }
            .into(),
        );
        case.actions.push(
            Request {
                request: format!("query @explain(type: execute) {selection}").into(),
                expected_data: m::all(json!([
                    m::explain_scan(json!({ "indexFetches": fetches })),
                    m::explain_pattern(json!({
                        "explain": { "operationNode": [{ "selectTopNode": top }] }
                    }))
                ])),
                ..Default::default()
            }
            .into(),
        );
    }
    case
}
