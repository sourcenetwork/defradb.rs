//! An explicit branchable collection sync succeeds only when a connected
//! peer answered it with its heads (#3759).

use integration_test::actions::{
    Actions, AddCollection, AddDoc, AdmissionSpec, ConnectPeers, NewNode, Request,
    SyncBranchableCollection,
};
use integration_test::scenario::Common;
use integration_test::test_case::TestCase;
use serde_json::json;

const RECEIVER: &str = "db0";
const SOURCE: &str = "db1";
const SDL: &str = "type User @branchable { name: String }";

fn on(node: &str) -> Common {
    Common {
        node: Some(node.into()),
        ..Default::default()
    }
}

fn node(name: &str, admission: Option<AdmissionSpec>) -> Vec<Actions> {
    vec![
        NewNode {
            network: true,
            admission: admission.map(Box::new),
            common: on(name),
            ..Default::default()
        }
        .into(),
        AddCollection {
            sdl: SDL.into(),
            common: on(name),
            ..Default::default()
        }
        .into(),
    ]
}

fn connect() -> Actions {
    ConnectPeers {
        target: SOURCE.into(),
        common: on(RECEIVER),
        ..Default::default()
    }
    .into()
}

fn sync(expected_error: Option<&str>) -> Actions {
    SyncBranchableCollection {
        collections: vec!["User".into()],
        collection_index: 0,
        expected_error: expected_error.map(str::to_owned),
        common: on(RECEIVER),
        ..Default::default()
    }
    .into()
}

#[test]
#[mantra_macros::req_test("defra.net.sync.branchable_answered.no_peer")]
fn a_branchable_sync_with_no_connected_peer_fails() {
    let mut actions = node(RECEIVER, None);
    actions.push(sync(Some(
        "timeout while syncing branchable collection: no peer is connected",
    )));
    TestCase::from_actions(actions).execute();
}

/// The second sync's peer answers with a head the receiver already holds:
/// nothing new arrives, and the sync still succeeds.
#[test]
#[mantra_macros::req_test("defra.net.sync.branchable_answered.up_to_date")]
fn a_branchable_sync_a_peer_answered_with_nothing_new_succeeds() {
    let mut actions = node(RECEIVER, None);
    actions.extend(node(SOURCE, None));
    actions.push(
        AddDoc {
            collection: "User".into(),
            doc_map: Some(json!({ "name": "John" })),
            common: on(SOURCE),
            ..Default::default()
        }
        .into(),
    );
    actions.push(connect());
    actions.push(sync(None));
    actions.push(sync(None));
    actions.push(
        Request {
            request: "query { User { name } }".into(),
            expected_data: json!({ "User": [{ "name": "John" }] }),
            common: on(RECEIVER),
            ..Default::default()
        }
        .into(),
    );
    TestCase::from_actions(actions).execute();
}

/// The peer holds the collection but no document of it, so it answers with
/// no heads at all: that is an answer, and the sync succeeds with nothing
/// to merge.
#[test]
#[mantra_macros::req_test("defra.net.sync.branchable_answered.no_heads")]
fn a_branchable_sync_a_peer_answered_with_no_heads_succeeds() {
    let mut actions = node(RECEIVER, None);
    actions.extend(node(SOURCE, None));
    actions.push(connect());
    actions.push(sync(None));
    actions.push(
        Request {
            request: "query { User { name } }".into(),
            expected_data: json!({ "User": [] }),
            common: on(RECEIVER),
            ..Default::default()
        }
        .into(),
    );
    TestCase::from_actions(actions).execute();
}

/// The only peer admits no request (an empty rate bucket that never
/// refills), so it answers the sync with an error instead of its heads.
/// Both nodes take admission limits, so both are Rust nodes under go-http.
#[test]
#[mantra_macros::req_test("defra.net.sync.branchable_answered.refused")]
fn a_branchable_sync_every_peer_refused_fails() {
    let mut actions = node(
        RECEIVER,
        Some(AdmissionSpec {
            max_pending_dags: 1000,
            rate_limit_burst: 500,
            rate_limit_rate: 50.0,
            max_active_car_serves: None,
            deferral_peer_bytes: None,
            max_doc_sync_request_doc_ids: None,
        }),
    );
    actions.extend(node(
        SOURCE,
        Some(AdmissionSpec {
            max_pending_dags: 8,
            rate_limit_burst: 0,
            rate_limit_rate: 0.0,
            max_active_car_serves: None,
            deferral_peer_bytes: None,
            max_doc_sync_request_doc_ids: None,
        }),
    ));
    actions.push(connect());
    actions.push(sync(Some(
        "branchable collection sync refused by every peer that answered: rate limited: too \
         many requests, retry later",
    )));
    TestCase::from_actions(actions).execute();
}
