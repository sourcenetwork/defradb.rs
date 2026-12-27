//! An explicit document sync returns once every document it asked for has
//! merged, however many times each merge is reported (#3468), and a
//! document it already holds does not keep it waiting.

use integration_test::actions::{
    Actions, AddCollection, AddDoc, AdmissionSpec, ConnectPeers, NewNode, Request, SyncDocs,
};
use integration_test::scenario::{captures, Common, Text};
use integration_test::test_case::TestCase;
use integration_test::ClientType;
use serde_json::{json, Value};

const RECEIVER: &str = "db0";
const SENDER: &str = "db1";
const DOCS: usize = 6;

fn on(node: &str) -> Common {
    Common {
        node: Some(node.into()),
        ..Default::default()
    }
}

fn doc_ref(i: usize) -> String {
    format!("doc{i}")
}

/// The receiver and sender on pinc, whose document sync waits on merge
/// reports, connected but not subscribed, so only the sync brings documents.
fn connected_peers() -> Vec<Actions> {
    peers_with_admission(false)
}

fn peers_with_admission(refuse: bool) -> Vec<Actions> {
    let mut actions: Vec<Actions> = Vec::new();
    for node in [RECEIVER, SENDER] {
        actions.push(
            NewNode {
                network: true,
                admission: refuse.then(|| {
                    Box::new(AdmissionSpec {
                        max_pending_dags: 1000,
                        rate_limit_burst: if node == SENDER { 0 } else { 500 },
                        rate_limit_rate: if node == SENDER { 0.0 } else { 50.0 },
                        max_active_car_serves: None,
                        deferral_peer_bytes: None,
                        max_doc_sync_request_doc_ids: None,
                    })
                }),
                common: on(node),
                ..Default::default()
            }
            .into(),
        );
        actions.push(
            AddCollection {
                sdl: "type Users { name: String }".into(),
                common: on(node),
                ..Default::default()
            }
            .into(),
        );
    }
    actions.push(
        ConnectPeers {
            target: SENDER.into(),
            common: on(RECEIVER),
            ..Default::default()
        }
        .into(),
    );
    actions
}

#[test]
#[mantra_macros::req_test("defra.net.sync.documents_complete")]
fn a_rate_limited_sync_reports_the_requested_document_missing() {
    let mut actions = peers_with_admission(true);
    actions.push(
        AddDoc {
            collection: "Users".into(),
            doc_map: Some(json!({"name": "held"})),
            common: Common {
                capture: captures([("held", "/docID")]),
                ..on(SENDER)
            },
            ..Default::default()
        }
        .into(),
    );
    actions.push(
        SyncDocs {
            collection: "Users".into(),
            concurrency: 1,
            doc_ids: vec![Text::reference("held")],
            expected_missing: Some(vec![Text::reference("held")]),
            within_millis: Some(8_000),
            common: on(RECEIVER),
            ..Default::default()
        }
        .into(),
    );
    actions.push(
        Request {
            request: "query { Users { name } }".into(),
            expected_data: json!({"Users":[]}),
            common: on(RECEIVER),
            ..Default::default()
        }
        .into(),
    );
    TestCase {
        client_types: Some(&[ClientType::InProcess]),
        ..TestCase::from_actions(actions)
    }
    .execute();
}

/// The six documents, created on the sender.
fn sender_docs() -> Vec<Actions> {
    (0..DOCS)
        .map(|i| {
            AddDoc {
                collection: "Users".into(),
                doc_map: Some(json!({ "name": format!("user{i}") })),
                common: Common {
                    node: Some(SENDER.into()),
                    capture: captures([(doc_ref(i).as_str(), "/docID")]),
                    ..Default::default()
                },
                ..Default::default()
            }
            .into()
        })
        .collect()
}

/// The receiver asks for the documents `docs`, and the call must return
/// within `within_millis` when it is set.
fn sync(docs: impl Iterator<Item = usize>, within_millis: Option<u64>) -> Actions {
    SyncDocs {
        collection: "Users".into(),
        doc_ids: docs.map(|i| Text::reference(&doc_ref(i))).collect(),
        concurrency: 1,
        within_millis,
        common: on(RECEIVER),
        ..Default::default()
    }
    .into()
}

/// A query on the receiver, right after the sync, returns all six documents.
fn all_docs_on_receiver() -> Actions {
    let users: Vec<Value> = (0..DOCS)
        .map(|i| json!({ "name": format!("user{i}") }))
        .collect();
    Request {
        request: "query { Users(order: {name: ASC}) { name } }".into(),
        expected_data: json!({ "Users": users }),
        common: on(RECEIVER),
        ..Default::default()
    }
    .into()
}

#[test]
#[mantra_macros::req_test("defra.net.sync.documents_complete")]
fn a_document_sync_returns_once_every_asked_document_merged() {
    let mut actions = connected_peers();
    actions.extend(sender_docs());
    actions.push(sync(0..DOCS, None));
    actions.push(all_docs_on_receiver());
    TestCase::from_actions(actions).execute();
}

/// The receiver holds `doc0` from a first sync, then asks for all six. The
/// peer's answer for `doc0` names a head already merged, so nothing merges
/// for it; the sync still returns once the other five merge, before its 3 s
/// idle timeout would end the wait.
#[test]
#[mantra_macros::req_test("defra.net.sync.documents_already_held")]
fn a_document_already_held_does_not_hold_up_the_sync() {
    let mut actions = connected_peers();
    actions.extend(sender_docs());
    actions.push(sync(0..1, None));
    actions.push(sync(0..DOCS, Some(2_500)));
    actions.push(all_docs_on_receiver());
    TestCase::from_actions(actions).execute();
}

/// The receiver asks for one document the sender holds and one no peer holds.
/// The sync returns Ok after its timeout and names only the second as missing.
#[test]
#[mantra_macros::req_test("defra.net.sync.documents_complete")]
fn a_partial_document_sync_reports_the_missing_ids() {
    let mut actions = connected_peers();
    actions.push(
        NewNode {
            common: on("db2"),
            ..Default::default()
        }
        .into(),
    );
    actions.push(
        AddCollection {
            sdl: "type Users { name: String }".into(),
            common: on("db2"),
            ..Default::default()
        }
        .into(),
    );
    actions.push(
        AddDoc {
            collection: "Users".into(),
            doc_map: Some(json!({ "name": "missing" })),
            common: Common {
                node: Some("db2".into()),
                capture: captures([("missing", "/docID")]),
                ..Default::default()
            },
            ..Default::default()
        }
        .into(),
    );
    actions.push(
        AddDoc {
            collection: "Users".into(),
            doc_map: Some(json!({ "name": "present" })),
            common: Common {
                node: Some(SENDER.into()),
                capture: captures([("present", "/docID")]),
                ..Default::default()
            },
            ..Default::default()
        }
        .into(),
    );
    actions.push(
        SyncDocs {
            collection: "Users".into(),
            concurrency: 1,
            doc_ids: vec![Text::reference("present"), Text::reference("missing")],
            expected_missing: Some(vec![Text::reference("missing")]),
            within_millis: Some(8_000),
            common: on(RECEIVER),
            ..Default::default()
        }
        .into(),
    );
    actions.push(
        Request {
            request: "query { Users { name } }".into(),
            expected_data: json!({ "Users": [{ "name": "present" }] }),
            common: on(RECEIVER),
            ..Default::default()
        }
        .into(),
    );
    TestCase {
        client_types: Some(&[ClientType::InProcess]),
        ..TestCase::from_actions(actions)
    }
    .execute();
}
