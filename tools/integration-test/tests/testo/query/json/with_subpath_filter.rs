use integration_test::actions::{AddCollection, AddDoc, Request};
use integration_test::m;
use integration_test::test_case::TestCase;
use serde_json::json;

fn scenario(id: &'static str, sdl: &str, explain: Option<serde_json::Value>) -> TestCase {
    let mut actions = vec![
        AddCollection {
            sdl: sdl.into(),
            ..Default::default()
        }
        .into(),
        AddDoc {
            collection: "jsonBlob".into(),
            doc_map: Some(json!({"jsonField": {"i": {"love": "eating my family and commas"}}})),
            ..Default::default()
        }
        .into(),
        AddDoc {
            collection: "jsonBlob".into(),
            doc_map: Some(json!({"jsonField": {"i": {"love": "nothing"}}})),
            ..Default::default()
        }
        .into(),
        AddDoc {
            collection: "jsonBlob".into(),
            doc_map: Some(json!({"jsonField": {"other": 1}})),
            ..Default::default()
        }
        .into(),
        Request {
            request: r#"
                query {
                    jsonBlob(filter: {jsonField: {i: {love: {_like: "%family%"}}}}) {
                        jsonField
                    }
                }
            "#
            .into(),
            expected_data: json!({
                "jsonBlob": [
                    {"jsonField": {"i": {"love": "eating my family and commas"}}}
                ]
            }),
            ..Default::default()
        }
        .into(),
    ];
    if let Some(expected_data) = explain {
        actions.push(
            Request {
                request: r#"
                    query @explain(type: execute) {
                        jsonBlob(filter: {jsonField: {i: {love: {_like: "%family%"}}}}) {
                            jsonField
                        }
                    }
                "#
                .into(),
                expected_data,
                ..Default::default()
            }
            .into(),
        );
    }
    TestCase {
        id: id.into(),
        actions,
        ..Default::default()
    }
}

#[test]
#[mantra_macros::req_test("defra.query.json.sub-paths")]
fn a_two_level_json_path_filter_matches() {
    scenario(
        integration_test::scenario_id!(),
        "type jsonBlob { jsonField: JSON }",
        None,
    )
    .execute();
}

#[test]
#[mantra_macros::req_test("defra.query.json.sub-paths")]
fn a_two_level_json_path_filter_matches_through_an_index() {
    scenario(
        integration_test::scenario_id!(),
        "type jsonBlob { jsonField: JSON @index }",
        Some(m::explain_scan(json!({"indexFetches": m::positive()}))),
    )
    .execute();
}
