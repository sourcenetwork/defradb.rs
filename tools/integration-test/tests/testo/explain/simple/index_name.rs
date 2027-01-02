use integration_test::actions::{AddCollection, Request};
use integration_test::m;
use integration_test::test_case::TestCase;
use integration_test::ClientType;
use serde_json::{json, Value};

// The shared plan patterns check the node hierarchy but drop scan attributes.
fn age_scan(filter: Value) -> Value {
    let scan = m::object(json!({"indexName":"by_age", "filter":filter}));
    let select = json!({"docID":null, "filter":null, "scanNode":scan});
    json!({"explain":{"operationNode":[{"selectTopNode":{"selectNode":select}}]}})
}

fn explain(id: &'static str, selection: &str, filter: Value) {
    TestCase {
        id,
        // Go's simple plans do not report indexName.
        client_types: Some(&[ClientType::InProcess, ClientType::RustHttp, ClientType::Cli]),
        ..TestCase::from_actions(vec![
            AddCollection {
                sdl: r#"type User { name: String @index(name: "by_name") age: Int @index(name: "by_age") }"#.into(),
                ..Default::default()
            }.into(),
            Request {
                request: format!("query @explain(type: simple) {{ {selection} }}").into(),
                expected_data: age_scan(filter),
                ..Default::default()
            }.into(),
        ])
    }.execute();
}

#[test]
#[mantra_macros::req_test("go.explain.default.index")]
fn an_age_filter_names_the_age_index() {
    explain(
        integration_test::scenario_id!(),
        "User(filter: {age: {_eq: 30}}) { name }",
        json!({"age":{"_eq":30}}),
    );
}

#[test]
#[mantra_macros::req_test("go.explain.default.index")]
fn ordering_by_age_names_the_age_index() {
    explain(
        integration_test::scenario_id!(),
        "User(order: {age: ASC}) { name age }",
        Value::Null,
    );
}
