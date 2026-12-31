//! How much of a version's history a pull takes from a peer
//! (`defra.view.sync.admission.ancestry_fetch`): a peer that names a history
//! and answers with junk is not followed for as long as it goes on.

use integration_test::actions::{
    Actions, AddCollection, AddDoc, AddView, ConnectPeers, DisconnectPeers,
    ExpectForgedHistoryTaken, NewNode, ReceiveView, Request, ServeForgedHistory, SyncView,
};
use integration_test::scenario::{Common, Eventually};
use integration_test::test_case::TestCase;
use integration_test::ClientType;
use serde_json::json;

/// What a pull's history may take: the limit, and the reply that passes it.
const HISTORY_BYTES: usize = (64 + 16) << 20;

fn on(node: &str) -> Common {
    Common {
        node: Some(node.into()),
        ..Default::default()
    }
}

fn node(name: &str) -> Actions {
    NewNode {
        network: true,
        common: on(name),
        ..Default::default()
    }
    .into()
}

#[test]
#[mantra_macros::req_test("defra.view.sync.admission.ancestry_fetch")]
fn a_pull_stops_taking_a_history_of_junk() {
    let actions: Vec<Actions> = vec![
        node("db0"),
        node("db1"),
        AddCollection {
            sdl: "type User { name: String }".into(),
            common: on("db0"),
            ..Default::default()
        }
        .into(),
        AddDoc {
            collection: "User".into(),
            doc_map: Some(json!({"name": "John"})),
            common: on("db0"),
            ..Default::default()
        }
        .into(),
        AddView {
            query: "User { name }".into(),
            sdl: "type UserView @storage(mode: Materialized) { name: String }".into(),
            common: on("db0"),
            ..Default::default()
        }
        .into(),
        ConnectPeers {
            target: "db0".into(),
            common: on("db1"),
            ..Default::default()
        }
        .into(),
        ReceiveView {
            from: "db0".into(),
            view: "UserView".into(),
            common: on("db1"),
            ..Default::default()
        }
        .into(),
        Request {
            request: "query { UserView { name } }".into(),
            expected_data: json!({"UserView": [{"name": "John"}]}),
            common: Common {
                eventually: Some(Eventually {
                    timeout_millis: Some(30_000),
                    ..Default::default()
                }),
                ..on("db1")
            },
            ..Default::default()
        }
        .into(),
        DisconnectPeers {
            targets: vec!["db0".into()],
            common: on("db1"),
            ..Default::default()
        }
        .into(),
        ServeForgedHistory {
            view: "UserView".into(),
            ancestors: 12,
            common: on("db1"),
        }
        .into(),
        SyncView {
            view: "UserView".into(),
            common: on("db1"),
            ..Default::default()
        }
        .into(),
        ExpectForgedHistoryTaken {
            at_most_bytes: HISTORY_BYTES,
            common: on("db1"),
        }
        .into(),
    ];
    TestCase {
        id: integration_test::scenario_id!(),
        client_types: Some(&[ClientType::InProcess]),
        without_db: true,
        actions: actions.into_iter().map(Into::into).collect(),
        ..Default::default()
    }
    .execute();
}
