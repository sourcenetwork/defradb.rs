use integration_test::actions::{
    Actions, AddCollection, AddCollectionSubscription, ConnectPeers, NewNode, Request,
};
use integration_test::m;
use integration_test::scenario::{captures, Common, Eventually};
use integration_test::test_case::TestCase;
use serde_json::json;

fn on(node: &str) -> Common {
    Common {
        node: Some(node.into()),
        ..Default::default()
    }
}

/// Two nodes with a branchable `TestDoc`, connected, each subscribed to it.
fn subscribed_pair() -> Vec<Actions> {
    let mut actions: Vec<Actions> = Vec::new();
    for node in ["db0", "db1"] {
        actions.extend([
            NewNode {
                network: true,
                common: on(node),
                ..Default::default()
            }
            .into(),
            AddCollection {
                sdl: "type TestDoc @branchable { name: String }".into(),
                common: on(node),
                ..Default::default()
            }
            .into(),
        ]);
    }
    actions.push(
        ConnectPeers {
            target: "db0".into(),
            common: on("db1"),
            ..Default::default()
        }
        .into(),
    );
    for node in ["db0", "db1"] {
        actions.push(
            AddCollectionSubscription {
                collections: vec!["TestDoc".into()],
                common: on(node),
                ..Default::default()
            }
            .into(),
        );
    }
    actions
}

#[test]
#[mantra_macros::req_test("defra.net.branchable_aliased_create")]
fn a_subscriber_receives_every_aliased_create() {
    let mut actions = subscribed_pair();
    actions.push(
        Request {
            request: r#"mutation {
                first: add_TestDoc(input: {name: "first"}) { _docID name }
                second: add_TestDoc(input: {name: "second"}) { _docID name }
                third: add_TestDoc(input: {name: "third"}) { _docID name }
            }"#
            .into(),
            expected_data: json!({
                "first": [{ "_docID": m::doc_id(), "name": "first" }],
                "second": [{ "_docID": m::doc_id(), "name": "second" }],
                "third": [{ "_docID": m::doc_id(), "name": "third" }]
            }),
            common: Common {
                capture: captures([
                    ("first", "/data/first/0/_docID"),
                    ("second", "/data/second/0/_docID"),
                    ("third", "/data/third/0/_docID"),
                ]),
                ..on("db0")
            },
            ..Default::default()
        }
        .into(),
    );
    for node in ["db0", "db1"] {
        actions.push(
            Request {
                request: "query { TestDoc(order: {name: ASC}) { _docID name } }".into(),
                expected_data: json!({ "TestDoc": [
                    { "_docID": m::r("first"), "name": "first" },
                    { "_docID": m::r("second"), "name": "second" },
                    { "_docID": m::r("third"), "name": "third" }
                ]}),
                common: Common {
                    eventually: (node == "db1").then(Eventually::default),
                    ..on(node)
                },
                ..Default::default()
            }
            .into(),
        );
    }
    let mut case = TestCase::from_actions(actions);
    case.id = integration_test::scenario_id!();
    case.without_db = true;
    case.execute();
}

#[test]
#[mantra_macros::req_test("defra.net.branchable_aliased_create_atomic")]
fn a_failed_alias_publishes_none_of_the_creates() {
    let mut actions = subscribed_pair();
    actions.extend([
        Request {
            request: r#"mutation {
                first: add_TestDoc(input: {name: "first"}) { _docID }
                again: add_TestDoc(input: {name: "first"}) { _docID }
            }"#
            .into(),
            expected_error: Some("a document with the given ID already exists".into()),
            common: on("db0"),
            ..Default::default()
        }
        .into(),
        Request {
            request: r#"mutation { add_TestDoc(input: {name: "marker"}) { _docID } }"#.into(),
            expected_data: json!({ "add_TestDoc": [{ "_docID": m::doc_id() }] }),
            common: on("db0"),
            ..Default::default()
        }
        .into(),
    ]);
    for node in ["db0", "db1"] {
        actions.push(
            Request {
                request: "query { TestDoc(order: {name: ASC}) { name } }".into(),
                expected_data: json!({ "TestDoc": [{ "name": "marker" }] }),
                common: Common {
                    eventually: (node == "db1").then(Eventually::default),
                    ..on(node)
                },
                ..Default::default()
            }
            .into(),
        );
    }
    let mut case = TestCase::from_actions(actions);
    case.id = integration_test::scenario_id!();
    case.without_db = true;
    case.execute();
}
