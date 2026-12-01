use integration_test::actions::{AddCollection, NewNode, Request};
use integration_test::scenario::{captures, Common, Text};
use integration_test::test_case::TestCase;
use serde_json::json;

#[test]
#[mantra_macros::req_test("defra.write_validator.truncate")]
fn truncate_validator_refusal_preserves_rows() {
    scenario(integration_test::scenario_id!(), Some(false));
}

#[test]
#[mantra_macros::req_test("defra.write_validator.truncate", "go.collection.truncate.filter")]
fn truncate_validator_acceptance_preserves_selection() {
    scenario(integration_test::scenario_id!(), Some(true));
}

#[test]
#[mantra_macros::req_test("defra.write_validator.truncate", "go.collection.truncate.filter")]
fn truncate_without_validator_preserves_selection() {
    scenario(integration_test::scenario_id!(), None);
}

#[test]
#[mantra_macros::req_test("defra.write_validator.truncate")]
fn truncate_validator_receives_exact_effective_filter() {
    let mut actions = vec![
        NewNode {
            accept_truncate: Some(false),
            expected_truncate_filters: vec![
                json!({"_and": [{"_docID": {"_in": ["bae-1"]}}, {"body": {"_eq": "remove"}}]}),
                json!(null),
            ],
            ..Default::default()
        }
        .into(),
        AddCollection {
            sdl: "type Notes { body: String }".into(),
            ..Default::default()
        }
        .into(),
    ];
    for request in [
        r#"mutation { truncate_Notes(docID: "bae-1", filter: {body: {_eq: "remove"}}) }"#,
        "mutation { truncate_Notes }",
    ] {
        actions.push(
            Request {
                request: request.into(),
                expected_error: Some("truncate refused by application".into()),
                ..Default::default()
            }
            .into(),
        );
    }
    TestCase {
        id: integration_test::scenario_id!(),
        actions,
        ..Default::default()
    }
    .execute();
}

#[test]
#[mantra_macros::req_test("defra.write_validator.truncate")]
fn truncate_explain_does_not_ask_validator() {
    TestCase {
        id: integration_test::scenario_id!(),
        actions: vec![
            NewNode {
                accept_truncate: Some(false),
                ..Default::default()
            }
            .into(),
            AddCollection {
                sdl: "type Notes { body: String }".into(),
                ..Default::default()
            }
            .into(),
            Request {
                request: "mutation @explain(type: execute) { truncate_Notes }".into(),
                expected_data: json!({"explain": {
                    "operationNode": [],
                    "executionSuccess": false,
                    "planExecutions": 1,
                    "sizeOfResult": 0,
                    "executionErrors": ["truncate mutations cannot be explained"]
                }}),
                ..Default::default()
            }
            .into(),
        ],
        ..Default::default()
    }
    .execute();
}

fn scenario(id: &'static str, validator: Option<bool>) {
    let accept = validator.unwrap_or(true);
    let mut actions = vec![
        NewNode {
            accept_truncate: validator,
            ..Default::default()
        }
        .into(),
        AddCollection {
            sdl: "type Notes { body: String }".into(),
            ..Default::default()
        }
        .into(),
        Request {
            request:
                r#"mutation { add_Notes(input: [{body: "keep"}, {body: "remove"}]) { body } }"#
                    .into(),
            expected_data: json!({"add_Notes": [{"body": "keep"}, {"body": "remove"}]}),
            ..Default::default()
        }
        .into(),
        Request {
            request: "{ Notes(filter: {body: {_eq: \"keep\"}}) { _docID } }".into(),
            expected_data: json!({"Notes": [{"_docID": integration_test::m::same("keep_id")}]}),
            common: Common {
                capture: captures([("keep_id", "/data/Notes/0/_docID")]),
                ..Default::default()
            },
            ..Default::default()
        }
        .into(),
        Request {
            request: Text::concat([
                Text::from("mutation { cleared: truncate_Notes(docID: \""),
                Text::reference("keep_id"),
                Text::from("\", filter: {body: {_eq: \"remove\"}}) }"),
            ]),
            expected_data: if accept {
                json!({"cleared": true})
            } else {
                json!(null)
            },
            expected_error: (!accept).then(|| "truncate refused by application".into()),
            ..Default::default()
        }
        .into(),
        Request {
            request: "{ Notes(order: {body: ASC}) { body } }".into(),
            expected_data: json!({"Notes": [{"body": "keep"}, {"body": "remove"}]}),
            ..Default::default()
        }
        .into(),
    ];
    for filtered in [true, false] {
        actions.push(
            Request {
                request: if filtered {
                    r#"mutation { cleared: truncate_Notes(filter: {body: {_eq: "remove"}}) }"#
                        .into()
                } else {
                    "mutation { cleared: truncate_Notes }".into()
                },
                expected_data: if accept {
                    json!({"cleared": true})
                } else {
                    json!(null)
                },
                expected_error: (!accept).then(|| "truncate refused by application".into()),
                ..Default::default()
            }
            .into(),
        );
        actions.push(
            Request {
                request: "{ Notes(order: {body: ASC}) { body } }".into(),
                expected_data: if !accept {
                    json!({"Notes": [{"body": "keep"}, {"body": "remove"}]})
                } else if filtered {
                    json!({"Notes": [{"body": "keep"}]})
                } else {
                    json!({"Notes": []})
                },
                ..Default::default()
            }
            .into(),
        );
    }
    TestCase {
        id,
        actions,
        ..Default::default()
    }
    .execute();
}
