//! A patch that adds a version under a new version ID binds a policy as one
//! that changes a version does: an active one registers the collection's
//! retained documents under the policy in the patch's transaction, and an
//! inactive one cannot carry the binding, since activating it later would
//! open them before they are registered.
//!
//! Requirement: `defra.acp.bind_existing`.

use integration_test::actions::{
    Actions, AddCollection, AddDACPolicy, AddDoc, GetCollections, PatchCollection,
    ReceiveCollectionVersion, Request, Restart,
};
use integration_test::m;
use integration_test::scenario::{captures, Common, Text};
use integration_test::test_case::TestCase;
use integration_test::ClientType;
use serde_json::json;

const CLIENTS: &[ClientType] = &[ClientType::InProcess, ClientType::RustHttp, ClientType::Cli];

fn seed(identity: u64) -> Common {
    Common {
        identity_seed: Some(identity),
        ..Default::default()
    }
}

/// A governed `Users` collection without a policy and one document, a policy,
/// and a version block the node holds for the patch to install.
fn setup() -> Vec<Actions> {
    vec![
        AddDACPolicy {
            policy: r#"
name: existing-users
resources:
- name: users
  permissions:
  - name: delete
  - name: read
  - name: update
"#
            .into(),
            expected_data: json!({ "policyID": m::nonempty_string() }),
            common: Common {
                identity_seed: Some(1),
                capture: captures([("policy", "/policyID")]),
                ..Default::default()
            },
            ..Default::default()
        }
        .into(),
        AddCollection {
            sdl: r#"type Users @governed(root: "users-root") { name: String }"#.into(),
            ..Default::default()
        }
        .into(),
        GetCollections {
            collection_name: Some("Users".into()),
            common: Common {
                capture: captures([("parent", "/collections/0/VersionID")]),
                ..Default::default()
            },
            ..Default::default()
        }
        .into(),
        AddDoc {
            collection: "Users".into(),
            doc_map: Some(json!({ "name": "Alice" })),
            common: Common {
                identity_seed: Some(2),
                retry: true,
                capture: captures([("doc", "/docID")]),
                ..Default::default()
            },
            ..Default::default()
        }
        .into(),
        ReceiveCollectionVersion {
            parent: Text::reference("parent"),
            common: Common {
                capture: captures([("next", "/versionID")]),
                ..Default::default()
            },
        }
        .into(),
    ]
}

/// The patch that copies `Users` to a version under the received ID, with the
/// policy bound on the copy, and `tail` after it.
fn bind(tail: &str, expected_error: Option<&str>) -> PatchCollection {
    PatchCollection {
        patch: Text::concat([
            Text::from(
                r#"[{"op":"copy","from":"/Users","path":"/NewUsers"},
                {"op":"replace","path":"/NewUsers/VersionID","value":""#,
            ),
            Text::reference("next"),
            Text::from(r#""},"#),
            Text::from(tail),
            Text::from(r#",{"op":"add","path":"/NewUsers/Policy","value":{"ID":""#),
            Text::reference("policy"),
            Text::from(r#"","ResourceName":"users"}}]"#),
        ]),
        expected_error: expected_error.map(Into::into),
        common: seed(1),
        ..Default::default()
    }
}

fn read(identity: u64, expected: serde_json::Value) -> Request {
    Request {
        request: "query { Users { _docID name } }".into(),
        expected_data: expected,
        common: seed(identity),
        ..Default::default()
    }
}

/// An inactive added version cannot carry the binding: activating it later
/// would open the retained documents before they are registered.
#[test]
#[mantra_macros::req_test("defra.acp.bind_existing")]
fn an_inactive_added_version_cannot_bind_a_policy() {
    let mut actions = setup();
    actions.extend([
        bind(
            r#"{"op":"replace","path":"/NewUsers/IsActive","value":false}"#,
            Some("cannot create an inactive version"),
        )
        .into(),
        // Nothing was bound: the collection is still open.
        read(
            3,
            json!({ "Users": [{ "_docID": m::r("doc"), "name": "Alice" }] }),
        )
        .into(),
    ]);
    TestCase {
        client_types: Some(CLIENTS),
        ..TestCase::from_actions(actions)
    }
    .execute();
}

/// An active added version registers the retained documents when it binds the
/// policy: the identity that did not create them reads none, and the binder
/// still reads its own. It retires the version it copies, so the collection
/// has one active version and patches again.
#[test]
#[mantra_macros::req_test("defra.acp.bind_existing")]
fn an_added_active_version_binding_a_policy_protects_the_retained_documents() {
    let mut actions = setup();
    actions.extend([
        bind(
            r#"{"op":"replace","path":"/Users/IsActive","value":false},
            {"op":"add","path":"/Users/Fields/-","value":{"Name":"note","Kind":11}}"#,
            None,
        )
        .into(),
        read(
            1,
            json!({ "Users": [{ "_docID": m::r("doc"), "name": "Alice" }] }),
        )
        .into(),
        read(3, json!({ "Users": [] })).into(),
        // The added version is the only active `Users` version, so the
        // collection can be patched again.
        PatchCollection {
            patch: r#"[{"op":"add","path":"/Users/Fields/-","value":{"Name":"extra","Kind":11}}]"#
                .into(),
            common: seed(1),
            ..Default::default()
        }
        .into(),
        read(
            1,
            json!({ "Users": [{ "_docID": m::r("doc"), "name": "Alice" }] }),
        )
        .into(),
    ]);
    TestCase {
        client_types: Some(CLIENTS),
        ..TestCase::from_actions(actions)
    }
    .execute();
}

/// An active added version with another name takes the collection's name from
/// the version it retires: the new name serves the added version and the old
/// name serves none, before and after a restart reloads the collections.
#[test]
#[mantra_macros::req_test("defra.acp.bind_existing")]
fn an_added_active_version_with_another_name_takes_the_collections_name() {
    let by_name = |name: &str, expected: serde_json::Value| -> Actions {
        GetCollections {
            collection_name: Some(name.into()),
            expected_data: expected,
            ..Default::default()
        }
        .into()
    };
    let members = || {
        json!({ "collections": [m::object(json!({
            "VersionID": m::r("next"),
            "Name": "Members",
        }))] })
    };
    let mut actions = setup();
    actions.extend([
        bind(
            r#"{"op":"replace","path":"/NewUsers/Name","value":"Members"},
            {"op":"replace","path":"/Users/IsActive","value":false},
            {"op":"add","path":"/Users/Fields/-","value":{"Name":"note","Kind":11}}"#,
            None,
        )
        .into(),
        by_name("Members", members()),
        by_name("Users", json!({ "collections": [] })),
        Restart::default().into(),
        by_name("Members", members()),
        by_name("Users", json!({ "collections": [] })),
    ]);
    TestCase {
        client_types: Some(CLIENTS),
        ..TestCase::from_actions(actions)
    }
    .execute();
}

/// A version that names its policy only by CID, a synced definition for a
/// policy this node does not hold, serves the collection with no policy. A
/// patch cannot activate it, as `SetActiveCollectionVersion` cannot, and the
/// collection and its documents stay as they were.
#[test]
#[mantra_macros::req_test("defra.acp.bind_existing")]
fn a_patch_cannot_activate_a_version_naming_a_policy_the_node_does_not_hold() {
    let mut actions = setup();
    actions.extend([
        // Stored inactive: it binds nothing, so the patch needs no grant.
        PatchCollection {
            patch: Text::concat([
                Text::from(
                    r#"[{"op":"copy","from":"/Users","path":"/NewUsers"},
                    {"op":"replace","path":"/NewUsers/VersionID","value":""#,
                ),
                Text::reference("next"),
                Text::from(
                    r#""},{"op":"replace","path":"/NewUsers/IsActive","value":false},
                    {"op":"add","path":"/NewUsers/PolicyCID","value":"bafyreifakecid"}]"#,
                ),
            ]),
            common: seed(1),
            ..Default::default()
        }
        .into(),
        PatchCollection {
            patch: Text::concat([
                Text::from(
                    r#"[{"op":"replace","path":"/Users/IsActive","value":false},
                    {"op":"add","path":"/Users/Fields/-","value":{"Name":"note","Kind":11}},
                    {"op":"replace","path":"/"#,
                ),
                Text::reference("next"),
                Text::from(r#"/IsActive","value":true}]"#),
            ]),
            expected_error: Some("which this node does not hold".into()),
            common: seed(1),
            ..Default::default()
        }
        .into(),
        // Refused whole: the collection is as it was.
        read(
            3,
            json!({ "Users": [{ "_docID": m::r("doc"), "name": "Alice" }] }),
        )
        .into(),
        PatchCollection {
            patch: r#"[{"op":"add","path":"/Users/Fields/-","value":{"Name":"extra","Kind":11}}]"#
                .into(),
            common: seed(1),
            ..Default::default()
        }
        .into(),
    ]);
    TestCase {
        client_types: Some(CLIENTS),
        ..TestCase::from_actions(actions)
    }
    .execute();
}

/// A patch that changes an active version by adding a `PolicyCID` would store
/// a new active version with policy: None and policy_cid: Some, the same
/// "must not be activated" state a synced definition has. The patch is refused
/// and the collection keeps its version and documents.
#[test]
#[mantra_macros::req_test("defra.acp.bind_existing")]
fn an_active_version_cannot_be_patched_to_name_a_policy_the_node_does_not_hold() {
    let mut actions = setup();
    actions.extend([
        PatchCollection {
            patch: r#"[{"op":"add","path":"/Users/PolicyCID","value":"bafyreifakecid"}]"#.into(),
            expected_error: Some("which this node does not hold".into()),
            common: seed(1),
            ..Default::default()
        }
        .into(),
        read(
            3,
            json!({ "Users": [{ "_docID": m::r("doc"), "name": "Alice" }] }),
        )
        .into(),
        PatchCollection {
            patch: r#"[{"op":"add","path":"/Users/Fields/-","value":{"Name":"extra","Kind":11}}]"#
                .into(),
            common: seed(1),
            ..Default::default()
        }
        .into(),
    ]);
    TestCase {
        client_types: Some(CLIENTS),
        ..TestCase::from_actions(actions)
    }
    .execute();
}

/// An added active version that names its policy only by CID would serve the
/// collection with no policy: the added-active guard refuses it, as the stored
/// activation is refused, and the collection is as it was.
#[test]
#[mantra_macros::req_test("defra.acp.bind_existing")]
fn a_patch_cannot_add_an_active_version_naming_a_policy_the_node_does_not_hold() {
    let mut actions = setup();
    actions.extend([
        PatchCollection {
            patch: Text::concat([
                Text::from(
                    r#"[{"op":"copy","from":"/Users","path":"/NewUsers"},
                    {"op":"replace","path":"/NewUsers/VersionID","value":""#,
                ),
                Text::reference("next"),
                Text::from(
                    r#""},{"op":"replace","path":"/Users/IsActive","value":false},
                    {"op":"add","path":"/NewUsers/PolicyCID","value":"bafyreifakecid"}]"#,
                ),
            ]),
            expected_error: Some("which this node does not hold".into()),
            common: seed(1),
            ..Default::default()
        }
        .into(),
        read(
            3,
            json!({ "Users": [{ "_docID": m::r("doc"), "name": "Alice" }] }),
        )
        .into(),
        PatchCollection {
            patch: r#"[{"op":"add","path":"/Users/Fields/-","value":{"Name":"extra","Kind":11}}]"#
                .into(),
            common: seed(1),
            ..Default::default()
        }
        .into(),
    ]);
    TestCase {
        client_types: Some(CLIENTS),
        ..TestCase::from_actions(actions)
    }
    .execute();
}

/// A synced version's `PolicyCID` is the binding its identity commits to.
/// Removing or changing it in a patch is a policy mutation, so a version
/// cannot have its binding stripped and be activated in the same patch to
/// serve a governed collection with no policy.
#[test]
#[mantra_macros::req_test("defra.acp.bind_existing")]
fn a_patch_cannot_remove_the_policy_cid_of_a_version() {
    let actions = vec![
        AddCollection {
            sdl: r#"type Empty @governed(root: "empty-root") { name: String }"#.into(),
            ..Default::default()
        }
        .into(),
        GetCollections {
            collection_name: Some("Empty".into()),
            common: Common {
                capture: captures([("parent", "/collections/0/VersionID")]),
                ..Default::default()
            },
            ..Default::default()
        }
        .into(),
        ReceiveCollectionVersion {
            parent: Text::reference("parent"),
            common: Common {
                capture: captures([("next", "/versionID")]),
                ..Default::default()
            },
        }
        .into(),
        // Stored inactive: it binds nothing, so the patch needs no grant.
        PatchCollection {
            patch: Text::concat([
                Text::from(
                    r#"[{"op":"copy","from":"/Empty","path":"/NewEmpty"},
                    {"op":"replace","path":"/NewEmpty/VersionID","value":""#,
                ),
                Text::reference("next"),
                Text::from(
                    r#""},{"op":"replace","path":"/NewEmpty/IsActive","value":false},
                    {"op":"add","path":"/NewEmpty/PolicyCID","value":"bafyreifakecid"}]"#,
                ),
            ]),
            common: seed(1),
            ..Default::default()
        }
        .into(),
        PatchCollection {
            patch: Text::concat([
                Text::from(
                    r#"[{"op":"replace","path":"/Empty/IsActive","value":false},
                    {"op":"remove","path":"/"#,
                ),
                Text::reference("next"),
                Text::from(r#"/PolicyCID"},{"op":"replace","path":"/"#),
                Text::reference("next"),
                Text::from(r#"/IsActive","value":true}]"#),
            ]),
            expected_error: Some("collection policy cannot be mutated".into()),
            common: seed(1),
            ..Default::default()
        }
        .into(),
        // Refused whole: the collection is as it was.
        GetCollections {
            collection_name: Some("Empty".into()),
            expected_data: json!({ "collections": [m::object(json!({
                "VersionID": m::r("parent"),
                "Name": "Empty",
                "IsActive": true,
            }))] }),
            ..Default::default()
        }
        .into(),
        PatchCollection {
            patch: r#"[{"op":"add","path":"/Empty/Fields/-","value":{"Name":"extra","Kind":11}}]"#
                .into(),
            common: seed(1),
            ..Default::default()
        }
        .into(),
    ];
    TestCase {
        client_types: Some(CLIENTS),
        ..TestCase::from_actions(actions)
    }
    .execute();
}
