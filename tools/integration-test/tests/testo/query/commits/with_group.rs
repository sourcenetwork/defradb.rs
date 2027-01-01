use integration_test::actions::{Actions, AddCollection, AddDoc, Request, UpdateDoc};
use integration_test::m;
use integration_test::scenario::{captures, Common, Text};
use integration_test::test_case::TestCase;
use integration_test::ClientType;
use serde_json::json;
use testo::action::ActionInstance;

fn history() -> Vec<ActionInstance<Actions>> {
    vec![
        AddCollection {
            sdl: "type Users { name: String age: Int }".into(),
            ..Default::default()
        }
        .into(),
        AddDoc {
            collection: "Users".into(),
            doc_map: Some(json!({ "name": "John", "age": 21 })),
            common: Common {
                capture: captures([("doc", "/docID")]),
                ..Default::default()
            },
            ..Default::default()
        }
        .into(),
        Request {
            request: "{ _commits { cid } }".into(),
            expected_data: json!({ "_commits": [{"cid": m::cid()}, {"cid": m::cid()}, {"cid": m::cid()}] }),
            common: Common {
                capture: captures([
                    ("first", "/data/_commits/0/cid"),
                    ("second", "/data/_commits/1/cid"),
                    ("third", "/data/_commits/2/cid"),
                ]),
                ..Default::default()
            },
            ..Default::default()
        }
        .into(),
    ]
}

#[test]
#[mantra_macros::req_test("go.query.commits.group", "go.query.commits.null-args")]
fn query_commits_empty_group() {
    let mut actions = history();
    let members = m::unordered(json!([
        {"cid": m::r("first")}, {"cid": m::r("second")}, {"cid": m::r("third")}
    ]));
    actions.extend([
        Request {
            request: "{ _commits(groupBy: null) { cid } }".into(),
            expected_data: json!({ "_commits": members }),
            ..Default::default()
        }
        .into(),
        Request {
            request: "{ _commits(groupBy: []) { GROUP { cid } } }".into(),
            expected_data: json!({ "_commits": [{ "GROUP": members }] }),
            ..Default::default()
        }
        .into(),
        Request {
            request: "query($keys: [commitFields!]) { _commits(groupBy: $keys, limit: 1) { GROUP { cid } COUNT(field: links) } }".into(),
            variables: Some(json!({ "keys": [] })),
            expected_data: json!({ "_commits": [{ "GROUP": members, "COUNT": 2 }] }),
            ..Default::default()
        }
        .into(),
    ]);
    TestCase {
        id: integration_test::scenario_id!(),
        actions,
        ..Default::default()
    }
    .execute();
}

#[test]
#[mantra_macros::req_test("defra.query.commits.group-count")]
fn query_commits_empty_group_count() {
    let mut actions = history();
    for (request, rows) in [
        ("{ _commits(groupBy: []) { COUNT } }", json!([{"COUNT": 3}])),
        ("{ _commits(groupBy: [], offset: 1) { COUNT } }", json!([])),
        (
            "{ _commits(groupBy: [], filter: {fieldName: {_neq: \"age\"}}) { COUNT } }",
            json!([{"COUNT": 2}]),
        ),
        (
            "{ _commits(groupBy: [], filter: {fieldName: {_eq: \"missing\"}}) { COUNT } }",
            json!([]),
        ),
    ] {
        actions.push(
            Request {
                request: request.into(),
                expected_data: json!({ "_commits": rows }),
                ..Default::default()
            }
            .into(),
        );
    }
    TestCase {
        id: integration_test::scenario_id!(),
        // Rust counts commits directly; Go requires an explicit property to count.
        client_types: Some(&[ClientType::InProcess, ClientType::RustHttp, ClientType::Cli]),
        actions,
        ..Default::default()
    }
    .execute();
}

#[test]
#[mantra_macros::req_test("go.query.commits.group")]
fn query_commits_keyed_groups() {
    let mut actions = history();
    actions.extend([
        Request {
            request: "{ _commits(groupBy: [cid]) { cid GROUP { cid } } }".into(),
            expected_data: json!({ "_commits": m::unordered(json!([
                {"cid": m::r("first"), "GROUP": [{"cid": m::r("first")}]},
                {"cid": m::r("second"), "GROUP": [{"cid": m::r("second")}]},
                {"cid": m::r("third"), "GROUP": [{"cid": m::r("third")}]}
            ])) }),
            ..Default::default()
        }
        .into(),
        UpdateDoc {
            collection: "Users".into(),
            doc_id: Text::reference("doc"),
            doc_map: json!({ "age": 22 }),
            expected_data: json!({}),
            ..Default::default()
        }
        .into(),
        Request {
            request: "{ _commits(groupBy: [height], order: {height: ASC}) { height GROUP { fieldName } } }".into(),
            expected_data: json!({ "_commits": [
                { "height": 1, "GROUP": m::unordered(json!([{"fieldName":"age"}, {"fieldName":"name"}, {"fieldName":"_C"}])) },
                { "height": 2, "GROUP": m::unordered(json!([{"fieldName":"age"}, {"fieldName":"_C"}])) }
            ] }),
            ..Default::default()
        }
        .into(),
        Request {
            request: "{ _commits(groupBy: [fieldName]) { fieldName GROUP { height } } }".into(),
            expected_data: json!({ "_commits": m::unordered(json!([
                {"fieldName":"age", "GROUP": m::unordered(json!([{"height":1}, {"height":2}]))},
                {"fieldName":"name", "GROUP": [{"height":1}]},
                {"fieldName":"_C", "GROUP": m::unordered(json!([{"height":1}, {"height":2}]))}
            ])) }),
            ..Default::default()
        }
        .into(),
    ]);
    for request in [
        "{ _commits(groupBy: []) { cid } }",
        "{ _commits(groupBy: [cid]) { cid height } }",
        "{ _commits(groupBy: []) { links { cid } } }",
        "{ _commits(groupBy: []) { heads { cid } } }",
    ] {
        actions.push(
            Request {
                request: request.into(),
                expected_error: Some("cannot select a non-group-by field at group-level".into()),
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
