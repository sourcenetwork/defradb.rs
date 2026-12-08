//! Keys a node releases to a peer travel in the hybrid X-Wing envelope
//! (`defra.encryption.peer.hybrid_envelope.exchange`). Rust nodes neither send
//! nor accept the classical X25519 envelope, so a peer that reads the
//! plaintext got its keys under the hybrid one. Under go-http these nodes are
//! Go nodes, which use the classical envelope between themselves and read the
//! same documents.

use integration_test::actions::{
    Actions, AddCollection, AddDoc, AddReplicator, ConnectPeers, NewNode, Request, Restart,
    WaitForPeersEvents,
};
use integration_test::scenario::{Common, Eventually};
use integration_test::test_case::TestCase;
use serde_json::json;

fn on(node: &str) -> Common {
    Common {
        node: Some(node.into()),
        ..Default::default()
    }
}

/// A networked node with a KMS and a Users collection; kept on disk when
/// `persisted`, so a restart finds its keys.
fn node(name: &str, persisted: bool) -> [Actions; 3] {
    [
        NewNode {
            network: true,
            kms: true,
            database_dir: persisted.then(String::new),
            common: on(name),
            ..Default::default()
        }
        .into(),
        AddCollection {
            sdl: "type Users { name: String age: Int }".into(),
            common: on(name),
            ..Default::default()
        }
        .into(),
        WaitForPeersEvents {
            start: true,
            common: on(name),
            ..Default::default()
        }
        .into(),
    ]
}

/// db0 writes one document under document encryption and one with only its
/// `name` field encrypted.
fn encrypted_docs() -> [Actions; 2] {
    [
        AddDoc {
            collection: "Users".into(),
            doc_map: Some(json!({ "name": "Islam", "age": 33 })),
            is_doc_encrypted: Some(true),
            encrypted_fields: Some(Vec::new()),
            common: on("db0"),
            ..Default::default()
        }
        .into(),
        AddDoc {
            collection: "Users".into(),
            doc_map: Some(json!({ "name": "Andy", "age": 21 })),
            encrypted_fields: Some(vec!["name".into()]),
            common: on("db0"),
            ..Default::default()
        }
        .into(),
    ]
}

/// db0 replicates to db1, and db1 reads both documents in plaintext.
fn replicated_and_read() -> [Actions; 3] {
    [
        ConnectPeers {
            target: "db0".into(),
            common: on("db1"),
            ..Default::default()
        }
        .into(),
        AddReplicator {
            target: "db1".into(),
            common: on("db0"),
            ..Default::default()
        }
        .into(),
        Request {
            request: "query { Users(order: {age: ASC}) { name age } }".into(),
            expected_data: json!({ "Users": [
                { "name": "Andy", "age": 21 },
                { "name": "Islam", "age": 33 },
            ] }),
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
    ]
}

#[test]
#[mantra_macros::req_test("defra.encryption.peer.hybrid_envelope.exchange")]
fn a_peer_reads_documents_and_fields_encrypted_on_another_node() {
    let mut actions: Vec<Actions> = [node("db0", false), node("db1", false)]
        .into_iter()
        .flatten()
        .collect();
    actions.extend(encrypted_docs());
    actions.extend(replicated_and_read());
    TestCase::from_actions(actions).execute();
}

/// Keys db0 stored before it restarted are wrapped for db1 afterwards.
#[test]
#[mantra_macros::req_test("defra.encryption.peer.hybrid_envelope.exchange")]
fn a_restarted_key_holder_wraps_its_stored_keys_for_a_peer() {
    let mut actions: Vec<Actions> = node("db0", true).into();
    actions.extend(encrypted_docs());
    actions.push(
        Restart {
            common: on("db0"),
            ..Default::default()
        }
        .into(),
    );
    actions.push(
        WaitForPeersEvents {
            start: true,
            common: on("db0"),
            ..Default::default()
        }
        .into(),
    );
    actions.extend(node("db1", false));
    actions.extend(replicated_and_read());
    TestCase::from_actions(actions).execute();
}
