//! Local-only collection declaration and description.

use integration_test::actions::{
    AddCollection, AddDoc, AddReplicator, GetCollections, NewNode, PatchCollection, Request, Wait,
};
use integration_test::m;
use integration_test::scenario::Common;
use integration_test::test_case::TestCase;
use serde_json::json;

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
                        m::object(json!({ "Name": "RemoteUsers", "IsLocal": false })),
                    ],
                }),
                ..Default::default()
            }
            .into(),
        ],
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
        ],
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
                sdl: "type LocalUsers @local { name: String }".into(),
                common: Common {
                    node: Some("db0".into()),
                    ..Default::default()
                },
                ..Default::default()
            }
            .into(),
            AddCollection {
                sdl: "type LocalUsers @local { name: String }".into(),
                common: Common {
                    node: Some("db1".into()),
                    ..Default::default()
                },
                ..Default::default()
            }
            .into(),
            AddReplicator {
                target: "db1".into(),
                common: Common {
                    node: Some("db0".into()),
                    ..Default::default()
                },
                ..Default::default()
            }
            .into(),
            AddDoc {
                collection: "LocalUsers".into(),
                doc_map: Some(json!({ "name": "Local only" })),
                common: Common {
                    node: Some("db0".into()),
                    retry: true,
                    ..Default::default()
                },
                ..Default::default()
            }
            .into(),
            Wait {
                millis: Some(500),
                common: Common {
                    node: Some("db1".into()),
                    ..Default::default()
                },
                ..Default::default()
            }
            .into(),
            Request {
                request: "query { LocalUsers { name } }".into(),
                expected_data: json!({ "LocalUsers": [] }),
                common: Common {
                    node: Some("db1".into()),
                    ..Default::default()
                },
                ..Default::default()
            }
            .into(),
        ],
        ..Default::default()
    }
    .execute();
}
