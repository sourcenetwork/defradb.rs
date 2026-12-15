//! A collection is an object of its resource, owned by its owner: relations
//! granted on it decide a `create` that names them.

use integration_test::actions::{AddDACActorRelationship, AddDoc, GetCollections};
use integration_test::scenario::{captures, Common, Text};
use integration_test::test_case::TestCase;
use integration_test::ClientType;
use serde_json::{json, Value};

use super::common::{add, notes, signing_node, Action, POLICY};

/// The notes policy, where only the holders of `creator` on the collection
/// create notes.
fn gated() -> String {
    POLICY
        .replace(
            "  - name: reader\n    types:\n    - actor\n",
            "  - name: reader\n    types:\n    - actor\n  - name: creator\n    types:\n    - actor\n",
        )
        .replace("  - name: delete\n", "  - name: delete\n  collection:\n    create: creator\n")
}

fn create(seed: u64, error: Option<&str>) -> Action {
    AddDoc {
        collection: "Notes".into(),
        doc_map: Some(json!({ "text": format!("by {seed}") })),
        expected_error: error.map(Into::into),
        common: Common {
            identity_seed: Some(seed),
            ..Default::default()
        },
        ..Default::default()
    }
    .into()
}

fn grant_on_collection(seed: u64, target: u64, expected: Result<Value, &str>) -> Action {
    let (expected_data, expected_error) = match expected {
        Ok(data) => (data, None),
        Err(error) => (Value::Null, Some(error.to_owned())),
    };
    AddDACActorRelationship {
        target_identity_seed: Some(target),
        collection: "Notes".into(),
        doc_id: Text::reference("c"),
        relation: "creator".into(),
        expected_data,
        expected_error,
        common: Common {
            identity_seed: Some(seed),
            ..Default::default()
        },
        ..Default::default()
    }
    .into()
}

#[test]
#[mantra_macros::req_test("defra.acp.relationship_collection.collection_object")]
fn a_relation_on_the_collection_admits_its_holders_to_create() {
    let mut actions = vec![signing_node()];
    actions.extend(add(&gated(), "p", 1));
    actions.extend([
        notes("p", 1),
        GetCollections {
            collection_name: Some("Notes".into()),
            common: Common {
                capture: captures([("c", "/collections/0/CollectionID")]),
                ..Default::default()
            },
            ..Default::default()
        }
        .into(),
        create(2, Some("not authorized to create document ")),
        create(1, Some("not authorized to create document ")),
        grant_on_collection(
            3,
            2,
            Err("failed to add document actor relationship with acp"),
        ),
        grant_on_collection(1, 2, Ok(json!({ "existedAlready": false }))),
        create(2, None),
        create(3, Some("not authorized to create document ")),
    ]);
    TestCase {
        id: integration_test::scenario_id!(),
        actions,
        client_types: Some(&[ClientType::InProcess]),
        ..Default::default()
    }
    .execute();
}
