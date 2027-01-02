//! Local-only collection declaration and description.

use integration_test::actions::{
    AddCollection, AddCollectionSubscription, AddDoc, AddReplicator, ConnectPeers, GetCollections,
    ListReplicators, NewNode, PatchCollection, PeerInfo, PushCommit, Request,
    SyncBranchableCollection, SyncCounters, SyncDocs, WaitForPeersEvents,
};
use integration_test::m;
use integration_test::scenario::{captures, Common, Eventually, Text};
use integration_test::test_case::TestCase;
use integration_test::ClientType;
use serde_json::json;

fn on(node: &str) -> Common {
    Common {
        node: Some(node.into()),
        ..Default::default()
    }
}

#[test]
#[mantra_macros::req_test("defra.collection_version.local_only")]
fn local_directive_is_reported_in_collection_description() {
    TestCase {
        id: integration_test::scenario_id!(),
        actions: vec![
            AddCollection {
                sdl: "type LocalUsers @local { name: String }".into(),
                ..Default::default()
            }
            .into(),
            AddCollection {
                sdl: "type RemoteUsers { name: String }".into(),
                ..Default::default()
            }
            .into(),
            GetCollections {
                expected_data: json!({
                    "collections": [
                        m::object(json!({ "Name": "LocalUsers", "IsLocal": true })),
                        // Left out when false, so a shared collection reads as Go's.
                        m::object(json!({ "Name": "RemoteUsers" })),
                    ],
                }),
                ..Default::default()
            }
            .into(),
        ],
        client_types: Some(&[ClientType::InProcess, ClientType::RustHttp, ClientType::Cli]),
        ..Default::default()
    }
    .execute();
}

#[test]
#[mantra_macros::req_test("defra.collection_version.local_only")]
fn local_directive_is_immutable() {
    TestCase {
        id: integration_test::scenario_id!(),
        actions: vec![
            AddCollection {
                sdl: "type LocalUsers @local { name: String }".into(),
                ..Default::default()
            }
            .into(),
            PatchCollection {
                patch: r#"[{"op":"replace","path":"/LocalUsers/IsLocal","value":false}]"#.into(),
                expected_error: Some(
                    "mutating IsLocal is not supported. Collection: LocalUsers".into(),
                ),
                ..Default::default()
            }
            .into(),
        ],
        client_types: Some(&[ClientType::InProcess, ClientType::RustHttp, ClientType::Cli]),
        ..Default::default()
    }
    .execute();
}

#[test]
#[mantra_macros::req_test("defra.collection_version.local_only")]
#[mantra_macros::req_test("defra.net.local_only")]
fn explicit_local_replicator_is_rejected() {
    TestCase {
        id: integration_test::scenario_id!(),
        actions: vec![
            NewNode {
                network: true,
                common: Common {
                    node: Some("db0".into()),
                    ..Default::default()
                },
                ..Default::default()
            }
            .into(),
            NewNode {
                network: true,
                common: Common {
                    node: Some("db1".into()),
                    ..Default::default()
                },
                ..Default::default()
            }
            .into(),
            AddCollection {
                sdl: "type Secrets @local { value: String }".into(),
                common: Common {
                    node: Some("db0".into()),
                    ..Default::default()
                },
                ..Default::default()
            }
            .into(),
            AddReplicator {
                target: "db1".into(),
                collections: vec!["Secrets".into()],
                expected_error: Some("collection is local-only. Name: Secrets".into()),
                common: Common {
                    node: Some("db0".into()),
                    ..Default::default()
                },
                ..Default::default()
            }
            .into(),
            AddCollectionSubscription {
                collections: vec!["Secrets".into()],
                expected_error: Some("collection is local-only. Name: Secrets".into()),
                common: on("db0"),
                ..Default::default()
            }
            .into(),
        ],
        client_types: Some(&[ClientType::InProcess, ClientType::RustHttp, ClientType::Cli]),
        ..Default::default()
    }
    .execute();
}

#[test]
#[mantra_macros::req_test("defra.collection_version.local_only")]
#[mantra_macros::req_test("defra.net.local_only")]
fn all_collection_replicator_skips_local_only_collections() {
    TestCase {
        id: integration_test::scenario_id!(),
        actions: vec![
            NewNode {
                network: true,
                common: on("db0"),
                ..Default::default()
            }
            .into(),
            NewNode {
                network: true,
                common: on("db1"),
                ..Default::default()
            }
            .into(),
            AddCollection {
                sdl: "type LocalUsers @local { name: String }".into(),
                common: on("db0"),
                ..Default::default()
            }
            .into(),
            AddCollection {
                sdl: "type Users { name: String }".into(),
                common: on("db0"),
                ..Default::default()
            }
            .into(),
            GetCollections {
                collection_name: Some("Users".into()),
                filtered: true,
                common: Common {
                    capture: captures([("users_collection", "/collections/0/CollectionID")]),
                    ..on("db0")
                },
                ..Default::default()
            }
            .into(),
            AddCollection {
                sdl: "type LocalUsers @local { name: String }".into(),
                common: on("db1"),
                ..Default::default()
            }
            .into(),
            AddCollection {
                sdl: "type Users { name: String }".into(),
                common: on("db1"),
                ..Default::default()
            }
            .into(),
            PeerInfo {
                id_only: true,
                common: Common {
                    capture: captures([("db1_peer", "/peerID")]),
                    ..on("db1")
                },
                ..Default::default()
            }
            .into(),
            AddReplicator {
                target: "db1".into(),
                common: on("db0"),
                ..Default::default()
            }
            .into(),
            AddDoc {
                collection: "LocalUsers".into(),
                doc_map: Some(json!({ "name": "Local only" })),
                common: Common {
                    capture: captures([("local_doc", "/docID")]),
                    retry: true,
                    ..on("db0")
                },
                ..Default::default()
            }
            .into(),
            AddDoc {
                collection: "Users".into(),
                doc_map: Some(json!({ "name": "Shared" })),
                common: Common {
                    capture: captures([("shared_doc", "/docID")]),
                    retry: true,
                    ..on("db0")
                },
                ..Default::default()
            }
            .into(),
            ListReplicators {
                full: true,
                expected_data: json!([{
                    "ID": m::r("db1_peer"),
                    "Addresses": [m::unique("all_collection_replicator_address")],
                    "CollectionIDs": [m::r("users_collection")],
                    "Status": 0,
                    "LastStatusChange": m::current_timestamp(),
                }]),
                common: on("db0"),
                ..Default::default()
            }
            .into(),
            Request {
                request: "query { Users { name } }".into(),
                expected_data: json!({ "Users": [{ "name": "Shared" }] }),
                common: Common {
                    eventually: Some(Eventually::default()),
                    ..on("db1")
                },
                ..Default::default()
            }
            .into(),
            Request {
                request: "query { LocalUsers { name } }".into(),
                expected_data: json!({ "LocalUsers": [] }),
                common: on("db1"),
                ..Default::default()
            }
            .into(),
        ],
        client_types: Some(&[ClientType::InProcess, ClientType::RustHttp, ClientType::Cli]),
        ..Default::default()
    }
    .execute();
}

#[test]
#[mantra_macros::req_test("defra.net.local_only")]
fn local_blocks_do_not_leave_the_source() {
    TestCase {
        id: integration_test::scenario_id!(),
        actions: vec![
            NewNode {
                network: true,
                common: on("db0"),
                ..Default::default()
            }
            .into(),
            NewNode {
                network: true,
                common: on("db1"),
                ..Default::default()
            }
            .into(),
            WaitForPeersEvents {
                start: true,
                common: on("db0"),
                ..Default::default()
            }
            .into(),
            AddCollection {
                sdl: "type LocalUsers @local { name: String }".into(),
                common: on("db0"),
                ..Default::default()
            }
            .into(),
            AddCollection {
                sdl: "type Users { name: String }".into(),
                common: on("db0"),
                ..Default::default()
            }
            .into(),
            AddCollection {
                sdl: "type Users { name: String }".into(),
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
            WaitForPeersEvents {
                replicator_completed: Some("db1".into()),
                common: on("db0"),
                ..Default::default()
            }
            .into(),
            SyncCounters {
                common: Common {
                    capture: captures([("announced_before_local", "/broadcast_announced_total")]),
                    ..on("db0")
                },
                ..Default::default()
            }
            .into(),
            AddDoc {
                collection: "LocalUsers".into(),
                doc_map: Some(json!({ "name": "Local only" })),
                common: Common {
                    retry: true,
                    ..on("db0")
                },
                ..Default::default()
            }
            .into(),
            AddDoc {
                collection: "Users".into(),
                doc_map: Some(json!({ "name": "Shared" })),
                common: Common {
                    capture: captures([("shared_doc", "/docID")]),
                    retry: true,
                    ..on("db0")
                },
                ..Default::default()
            }
            .into(),
            Request {
                request: "query { Users { name } }".into(),
                expected_data: json!({ "Users": [{ "name": "Shared" }] }),
                common: Common {
                    eventually: Some(Eventually::default()),
                    ..on("db1")
                },
                ..Default::default()
            }
            .into(),
            SyncCounters {
                at_most: [("broadcast_announced_total".to_owned(), 1)].into(),
                at_least: [("broadcast_announced_total".to_owned(), 1)].into(),
                since: [(
                    "broadcast_announced_total".to_owned(),
                    "announced_before_local".to_owned(),
                )]
                .into(),
                common: Common {
                    eventually: Some(Eventually::default()),
                    ..on("db0")
                },
                ..Default::default()
            }
            .into(),
        ],
        client_types: Some(&[ClientType::InProcess, ClientType::RustHttp, ClientType::Cli]),
        ..Default::default()
    }
    .execute();
}

#[test]
#[mantra_macros::req_test("defra.net.local_only")]
fn explicit_local_sync_is_rejected_on_every_rust_client() {
    TestCase {
        id: integration_test::scenario_id!(),
        actions: vec![
            NewNode {
                network: true,
                common: on("db0"),
                ..Default::default()
            }
            .into(),
            NewNode {
                network: true,
                common: on("db1"),
                ..Default::default()
            }
            .into(),
            AddCollection {
                sdl: "type Secret @local { name: String }".into(),
                common: on("db0"),
                ..Default::default()
            }
            .into(),
            AddCollection {
                sdl: "type Secret @local { name: String }".into(),
                common: on("db1"),
                ..Default::default()
            }
            .into(),
            AddDoc {
                collection: "Secret".into(),
                doc_map: Some(json!({ "name": "Leaked" })),
                common: Common {
                    capture: captures([("secret_doc", "/docID")]),
                    ..on("db0")
                },
                ..Default::default()
            }
            .into(),
            ConnectPeers {
                target: "db0".into(),
                common: on("db1"),
                ..Default::default()
            }
            .into(),
            SyncDocs {
                collection: "Secret".into(),
                doc_ids: vec![Text::reference("secret_doc")],
                concurrency: 1,
                expected_error: Some("collection is local-only. Name: Secret".into()),
                common: on("db1"),
                ..Default::default()
            }
            .into(),
            SyncBranchableCollection {
                collection_index: 0,
                collections: vec!["Secret".into()],
                expected_error: Some("collection is local-only. Name: Secret".into()),
                common: on("db1"),
                ..Default::default()
            }
            .into(),
        ],
        client_types: Some(&[ClientType::InProcess, ClientType::RustHttp, ClientType::Cli]),
        ..Default::default()
    }
    .execute();
}

#[test]
#[mantra_macros::req_test("defra.net.local_only")]
fn inbound_push_to_local_collection_stores_nothing() {
    TestCase {
        id: integration_test::scenario_id!(),
        actions: vec![
            NewNode {
                network: true,
                common: on("db0"),
                ..Default::default()
            }
            .into(),
            NewNode {
                network: true,
                common: on("db1"),
                ..Default::default()
            }
            .into(),
            AddCollection {
                sdl: "type Secret @local { name: String }".into(),
                common: on("db0"),
                ..Default::default()
            }
            .into(),
            AddCollection {
                sdl: "type Secret @local { name: String }".into(),
                common: on("db1"),
                ..Default::default()
            }
            .into(),
            GetCollections {
                collection_name: Some("Secret".into()),
                filtered: true,
                common: Common {
                    capture: captures([
                        ("secret_collection", "/collections/0/CollectionID"),
                        ("secret_version", "/collections/0/VersionID"),
                    ]),
                    ..on("db1")
                },
                ..Default::default()
            }
            .into(),
            AddDoc {
                collection: "Secret".into(),
                doc_map: Some(json!({ "name": "Leaked" })),
                common: Common {
                    capture: captures([("secret_doc", "/docID")]),
                    ..on("db0")
                },
                ..Default::default()
            }
            .into(),
            ConnectPeers {
                target: "db0".into(),
                common: on("db1"),
                ..Default::default()
            }
            .into(),
            PushCommit {
                target: "db1".into(),
                collection_id: Text::reference("secret_collection"),
                version_id: Text::reference("secret_version"),
                fields: [("name".to_owned(), json!("Leaked"))].into_iter().collect(),
                common: on("db1"),
                ..Default::default()
            }
            .into(),
            SyncCounters {
                at_least: [("receive_gate_refusals".to_owned(), 1)].into(),
                common: Common {
                    eventually: Some(Eventually::default()),
                    ..on("db1")
                },
                ..Default::default()
            }
            .into(),
            Request {
                request: "query { Secret { name } }".into(),
                expected_data: json!({ "Secret": [] }),
                common: on("db1"),
                ..Default::default()
            }
            .into(),
        ],
        client_types: Some(&[ClientType::InProcess]),
        ..Default::default()
    }
    .execute();
}
