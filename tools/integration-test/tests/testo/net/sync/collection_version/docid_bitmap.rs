//! `@docIDBitmap` is node-local and never travels with a synced definition.

use integration_test::actions::{
    AddCollection, ConnectPeers, GetCollections, NewNode, PatchCollection,
    SetActiveCollectionVersion, SyncCollectionVersions,
};
use integration_test::m;
use integration_test::scenario::{captures, Common, Text};
use integration_test::test_case::TestCase;
use serde_json::json;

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
    TestCase::from_actions(vec![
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
    ])
    .execute();
}

#[test]
#[mantra_macros::req_test("defra.docid_bitmap.sync")]
fn a_synced_new_root_starts_without_the_docid_bitmap() {
    TestCase::from_actions(vec![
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
    ])
    .execute();
}
