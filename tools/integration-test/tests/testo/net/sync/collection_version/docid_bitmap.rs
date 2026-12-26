//! `@docIDBitmap` is node-local and never travels with a synced definition.

use integration_test::actions::{
    AddCollection, AddDoc, AddReplicator, ConnectPeers, DeleteDoc, GetCollections, NewNode,
    PatchCollection, Request, SetActiveCollectionVersion, SyncCollectionVersions,
    WaitForPeersEvents, WaitForSync,
};
use integration_test::m;
use integration_test::scenario::{captures, Common, Text};
use integration_test::test_case::TestCase;
use integration_test::ClientType;
use serde_json::json;

/// Go refuses `@docIDBitmap` as an unknown directive.
const RUST_CLIENTS: &[ClientType] = &[ClientType::InProcess, ClientType::RustHttp, ClientType::Cli];

const SDL: &str = "type User @docIDBitmap { name: String }";

fn on(node: &str) -> Common {
    Common {
        node: Some(node.into()),
        ..Default::default()
    }
}

fn flag_test(version_reference: &str, value: bool) -> Text {
    Text::concat([
        Text::from(r#"[{"op":"test","path":"/"#),
        Text::reference(version_reference),
        Text::from(format!(r#"/DocIDBitmap","value":{value}}}]"#)),
    ])
}

#[test]
#[mantra_macros::req_test("defra.docid_bitmap.sync")]
fn a_synced_patch_keeps_the_local_docid_bitmap() {
    let mut case = TestCase::from_actions(vec![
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
            sdl: SDL.into(),
            common: on("db0"),
            ..Default::default()
        }
        .into(),
        AddCollection {
            sdl: SDL.into(),
            common: on("db1"),
            ..Default::default()
        }
        .into(),
        PatchCollection {
            patch: r#"[{"op":"add","path":"/User/Fields/-","value":{"Name":"age","Kind":"Int"}}]"#
                .into(),
            common: on("db0"),
            ..Default::default()
        }
        .into(),
        GetCollections {
            collection_name: Some("User".into()),
            filtered: true,
            common: Common {
                capture: captures([("patched", "/collections/0/VersionID")]),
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
        SyncCollectionVersions {
            version_ids: vec![Text::reference("patched")],
            common: on("db1"),
            ..Default::default()
        }
        .into(),
        // The synced successor is stored with this node's flag, not the peer's.
        PatchCollection {
            patch: flag_test("patched", true),
            common: on("db1"),
            ..Default::default()
        }
        .into(),
    ]);
    case.client_types = Some(RUST_CLIENTS);
    case.execute();
}

#[test]
#[mantra_macros::req_test("defra.docid_bitmap.sync")]
fn a_synced_new_root_starts_without_the_docid_bitmap() {
    let mut case = TestCase::from_actions(vec![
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
            sdl: SDL.into(),
            common: on("db0"),
            ..Default::default()
        }
        .into(),
        GetCollections {
            collection_name: Some("User".into()),
            filtered: true,
            common: Common {
                capture: captures([("version0", "/collections/0/VersionID")]),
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
        SyncCollectionVersions {
            version_ids: vec![Text::reference("version0")],
            common: on("db1"),
            ..Default::default()
        }
        .into(),
        SetActiveCollectionVersion {
            version_id: Text::reference("version0"),
            common: on("db1"),
            ..Default::default()
        }
        .into(),
        // The sender keeps the flag, but the receiver starts with it off.
        PatchCollection {
            patch: flag_test("version0", true),
            common: on("db0"),
            ..Default::default()
        }
        .into(),
        GetCollections {
            collection_name: Some("User".into()),
            filtered: true,
            expected_data: json!({
                "collections": [m::object(json!({ "DocIDBitmap": true }))],
            }),
            common: on("db0"),
            ..Default::default()
        }
        .into(),
        GetCollections {
            collection_name: Some("User".into()),
            filtered: true,
            expected_data: json!({
                "collections": [m::not(m::object(json!({ "DocIDBitmap": true })))],
            }),
            common: on("db1"),
            ..Default::default()
        }
        .into(),
    ]);
    case.client_types = Some(RUST_CLIENTS);
    case.execute();
}

#[test]
#[mantra_macros::req_test("defra.docid_bitmap.count")]
fn a_replicated_delete_lowers_the_count_on_both_nodes() {
    let count = |node: &str, value: u64| {
        Request {
            request: "query { COUNT(User: {}) }".into(),
            expected_data: json!({ "COUNT": value }),
            common: on(node),
            ..Default::default()
        }
        .into()
    };
    let head = |doc: &str, head: &str| {
        WaitForSync {
            doc_id: Some(Text::reference(doc)),
            common: Common {
                capture: captures([(head, "/cid")]),
                ..on("db0")
            },
            ..Default::default()
        }
        .into()
    };
    let synced = |doc: &str, head: &str| {
        WaitForSync {
            doc_id: Some(Text::reference(doc)),
            cid: Some(Text::reference(head)),
            expected_data: json!({}),
            common: on("db1"),
            ..Default::default()
        }
        .into()
    };
    let mut actions = Vec::new();
    for node in ["db0", "db1"] {
        actions.push(
            NewNode {
                network: true,
                common: on(node),
                ..Default::default()
            }
            .into(),
        );
        actions.push(
            AddCollection {
                sdl: SDL.into(),
                common: on(node),
                ..Default::default()
            }
            .into(),
        );
        actions.push(
            WaitForPeersEvents {
                start: true,
                common: on(node),
                ..Default::default()
            }
            .into(),
        );
    }
    actions.push(
        AddReplicator {
            target: "db1".into(),
            common: on("db0"),
            ..Default::default()
        }
        .into(),
    );
    for name in ["alice", "bob"] {
        actions.push(
            AddDoc {
                collection: "User".into(),
                doc_map: Some(json!({ "name": name })),
                common: Common {
                    retry: true,
                    capture: captures([(name, "/docID")]),
                    ..on("db0")
                },
                ..Default::default()
            }
            .into(),
        );
    }
    actions.extend([
        head("alice", "alice_created"),
        synced("alice", "alice_created"),
        head("bob", "bob_created"),
        synced("bob", "bob_created"),
        count("db0", 2),
        count("db1", 2),
        DeleteDoc {
            collection: "User".into(),
            doc_id: Text::reference("alice"),
            common: Common {
                retry: true,
                ..on("db0")
            },
            ..Default::default()
        }
        .into(),
        head("alice", "alice_deleted"),
        synced("alice", "alice_deleted"),
        count("db0", 1),
        count("db1", 1),
    ]);
    TestCase {
        id: integration_test::scenario_id!(),
        client_types: Some(RUST_CLIENTS),
        without_db: true,
        actions,
        ..Default::default()
    }
    .execute();
}
