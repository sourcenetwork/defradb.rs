//! A `@branchable` collection's definition carries the flag when it reaches a
//! peer by sync.
//!
//! The peer declares no SDL: it learns the collection from the definition
//! block alone (`SyncCollectionVersions`), activates it, and then pulls the
//! collection's history. It must hold the collection as branchable, or it
//! refuses that pull, and its collection-level `_commits` must be the
//! source's.

use integration_test::actions::{
    AddCollection, AddDoc, ConnectPeers, GetCollections, NewNode, Request,
    SetActiveCollectionVersion, SyncBranchableCollection, SyncCollectionVersions,
};
use integration_test::m;
use integration_test::scenario::{captures, Common, Text};
use integration_test::test_case::TestCase;
use serde_json::json;

const SDL: &str = "type User @branchable { name: String }";

fn on(node: &str) -> Common {
    Common {
        node: Some(node.into()),
        ..Default::default()
    }
}

#[test]
#[mantra_macros::req_test("defra.net.sync.branchable_definition")]
fn a_peer_that_only_syncs_a_branchable_definition_holds_it_branchable() {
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
        // Only db0 declares the SDL.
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
        AddDoc {
            collection: "User".into(),
            doc_map: Some(json!({ "name": "John" })),
            common: Common {
                retry: true,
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
        // db1 learns the collection from its definition block alone.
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
        // The synced definition must keep `@branchable`, exactly as db0 holds
        // the collection it declared.
        GetCollections {
            collection_name: Some("User".into()),
            filtered: true,
            expected_data: json!({
                "collections": [m::object(json!({
                    "Name": "User",
                    "IsActive": true,
                    "IsBranchable": true,
                }))],
            }),
            common: on("db1"),
            ..Default::default()
        }
        .into(),
        // The source's one write made one collection-level block.
        Request {
            request: "query { _commits(filter: {fieldName: {_eq: null}}) { cid } }".into(),
            expected_data: json!({ "_commits": [{ "cid": m::cid() }] }),
            common: Common {
                capture: captures([("collectionBlock", "/data/_commits/0/cid")]),
                ..on("db0")
            },
            ..Default::default()
        }
        .into(),
        // Holding the collection as branchable is what lets the receiver pull
        // its history; the collection DAG carries the document with it.
        SyncBranchableCollection {
            collections: vec!["User".into()],
            collection_index: 0,
            common: on("db1"),
            ..Default::default()
        }
        .into(),
        Request {
            request: "query { User { name } }".into(),
            expected_data: json!({ "User": [{ "name": "John" }] }),
            common: on("db1"),
            ..Default::default()
        }
        .into(),
        // The receiver's collection-level history is the source's: the same
        // block, not one of its own.
        Request {
            request: "query { _commits(filter: {fieldName: {_eq: null}}) { cid } }".into(),
            expected_data: json!({ "_commits": [{ "cid": m::r("collectionBlock") }] }),
            common: on("db1"),
            ..Default::default()
        }
        .into(),
    ])
    .execute();
}
