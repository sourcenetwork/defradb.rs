use super::{nac_on, seed, CLIENTS};
use integration_test::actions::{
    Actions, AddCollection, AddNACActorRelationship, AddNACCollectionRelationship, GetCollections,
    PatchCollection, ReceiveCollectionVersion, Request,
};
use integration_test::m;
use integration_test::scenario::{captures, Common, Text};
use integration_test::test_case::TestCase;
use serde_json::json;
use testo::action::ActionInstance;

const OWNER: u64 = 2;
const READER: u64 = 3;
const PATCHER: u64 = 4;

fn grant(caller: u64, reader: u64, existed: bool) -> AddNACCollectionRelationship {
    AddNACCollectionRelationship {
        collection: "Users".into(),
        relation: "reader".into(),
        target_identity_seed: Some(reader),
        expected_data: json!({"existedAlready": existed}),
        common: seed(caller),
        ..Default::default()
    }
}

fn read(caller: u64, allowed: bool) -> Request {
    Request {
        request: "query { Users { name } }".into(),
        expected_data: if allowed {
            json!({"Users": []})
        } else {
            json!(null)
        },
        expected_error: (!allowed)
            .then(|| "not authorized to perform operation. Permission: get-collection".into()),
        common: seed(caller),
        ..Default::default()
    }
}

fn users() -> Vec<ActionInstance<Actions>> {
    let mut actions = nac_on();
    // The patcher has no node-wide read or grant permission. Only ownership
    // of the replacement can make its grant succeed.
    for (relation, actor) in [("create-collection", OWNER), ("patch-collection", PATCHER)] {
        actions.push(
            AddNACActorRelationship {
                relation: relation.into(),
                target_identity_seed: Some(actor),
                common: seed(1),
                ..Default::default()
            }
            .into(),
        );
    }
    actions.extend(vec![
        AddCollection {
            sdl: "type Users { name: String }".into(),
            common: seed(OWNER),
            ..Default::default()
        }
        .into(),
        grant(OWNER, READER, false).into(),
        read(READER, true).into(),
        read(PATCHER, false).into(),
        GetCollections {
            collection_name: Some("Users".into()),
            filtered: true,
            common: Common {
                capture: captures([("parent", "/collections/0/VersionID")]),
                ..seed(OWNER)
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
    ]);
    actions
}

fn publish(last_op: &str) -> PatchCollection {
    PatchCollection {
        patch: Text::concat([
            r#"[{"op":"copy","from":"/Users","path":"/NewUsers"},
                {"op":"replace","path":"/NewUsers/VersionID","value":""#
                .into(),
            Text::reference("next"),
            r#""},"#.into(),
            last_op.into(),
            "]".into(),
        ]),
        common: seed(PATCHER),
        ..Default::default()
    }
}

fn active(caller: u64) -> GetCollections {
    GetCollections {
        collection_name: Some("Users".into()),
        filtered: true,
        expected_data: json!({"collections": [m::object(json!({
            "VersionID": m::r("next"), "CollectionID": m::r("parent"), "IsActive": true
        }))]}),
        common: seed(caller),
        ..Default::default()
    }
}

#[test]
#[mantra_macros::req_test("defra.collection_version.patch_replacement")]
fn replacing_all_versions_transfers_ownership_and_drops_readers() {
    let mut actions = users();
    actions.extend(vec![
        publish(r#"{"op":"remove","path":"/Users"}"#).into(),
        active(PATCHER).into(),
        read(OWNER, false).into(),
        read(READER, false).into(),
        grant(PATCHER, READER, false).into(),
        read(READER, true).into(),
    ]);
    TestCase {
        id: integration_test::scenario_id!(),
        actions,
        client_types: Some(CLIENTS),
        ..Default::default()
    }
    .execute();
}

#[test]
#[mantra_macros::req_test("defra.collection_version.patch_replacement")]
fn keeping_a_version_preserves_the_owner_and_readers() {
    let mut actions = users();
    actions.extend(vec![
        publish(r#"{"op":"replace","path":"/Users/IsActive","value":false}"#).into(),
        active(OWNER).into(),
        read(READER, true).into(),
        read(PATCHER, false).into(),
        grant(OWNER, READER, true).into(),
        // Removing just the inactive version still leaves its sibling.
        PatchCollection {
            patch: Text::concat([
                r#"[{"op":"remove","path":"/"#.into(),
                Text::reference("parent"),
                r#""}]"#.into(),
            ]),
            common: seed(PATCHER),
            ..Default::default()
        }
        .into(),
        active(OWNER).into(),
        read(READER, true).into(),
        read(PATCHER, false).into(),
        grant(OWNER, READER, true).into(),
    ]);
    TestCase {
        id: integration_test::scenario_id!(),
        actions,
        client_types: Some(CLIENTS),
        ..Default::default()
    }
    .execute();
}
