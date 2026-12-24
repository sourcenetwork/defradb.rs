//! A member's leave races an admin's re-grant on two nodes
//! (`defra.acp.relationship_collection.leave`). The owner, on db0, makes A an
//! admin, and A makes M a reader. Cut apart, A revokes M and grants M again
//! on db0, while M leaves on db1. When the nodes meet, the leave had not seen
//! the re-grant, so it cancels it (remove-wins): M reads nothing on either
//! node, and both hold the same log. A grant made after seeing the leave
//! brings M back on both.

use integration_test::actions::{
    Actions, AddDACActorRelationship, AddDoc, DeleteDACActorRelationship,
    GetRelationshipOperations, Request, WaitForPeersEvents,
};
use integration_test::m;
use integration_test::scenario::{captures, Common, Text};
use integration_test::test_case::TestCase;
use integration_test::ClientType;
use serde_json::{json, Value};

use super::regrant::{
    as_on, cut, eventually, holds_operations, judged, meet, node, notes_under, on,
};

const POLICY: &str = r#"
name: notes
resources:
- name: note
  relations:
  - name: admin
    manages:
    - reader
    types:
    - actor
  - name: reader
    types:
    - actor
  permissions:
  - name: read
    expr: reader + admin
  - name: share
    expr: reader + admin
  - name: decrypt
    expr: reader + admin
  - name: finalize
  - name: update
  - name: delete
"#;

const OWNER: u64 = 1;
const MEMBER: u64 = 2;
const ADMIN: u64 = 3;

fn grant(node: &str, by: u64, relation: &str, seed: Option<u64>, to_node: Option<&str>) -> Actions {
    AddDACActorRelationship {
        collection: "Notes".into(),
        doc_id: Text::reference("n"),
        relation: relation.into(),
        target_identity_seed: seed,
        target_identity_node: to_node.map(str::to_owned),
        expected_data: json!({ "existedAlready": false }),
        common: as_on(node, by),
        ..Default::default()
    }
    .into()
}

fn revoke(node: &str, by: u64, relation: &str, seed: u64) -> Actions {
    DeleteDACActorRelationship {
        collection: "Notes".into(),
        doc_id: Text::reference("n"),
        relation: relation.into(),
        target_identity_seed: Some(seed),
        expected_data: json!({ "recordFound": true }),
        common: as_on(node, by),
        ..Default::default()
    }
    .into()
}

/// What the member reads on `node`, eventually.
fn member_reads(node: &str, texts: &[&str]) -> Actions {
    let notes: Vec<Value> = texts.iter().map(|text| json!({ "text": text })).collect();
    Request {
        request: "query { Notes { text } }".into(),
        expected_data: json!({ "Notes": notes }),
        common: eventually(as_on(node, MEMBER)),
        ..Default::default()
    }
    .into()
}

#[test]
#[mantra_macros::req_test("defra.acp.relationship_collection.leave")]
fn a_leave_and_a_concurrent_regrant_converge_on_the_leave() {
    let mut actions = vec![node("db0", 10), node("db1", 11)];
    for name in ["db0", "db1"] {
        actions.extend(notes_under(POLICY, name));
    }
    actions.extend([
        AddDoc {
            collection: "Notes".into(),
            doc_map: Some(json!({ "text": "hello" })),
            common: Common {
                capture: captures([("n", "/docID")]),
                retry: true,
                ..as_on("db0", OWNER)
            },
            ..Default::default()
        }
        .into(),
        grant("db0", OWNER, "reader", None, Some("db1")),
        grant("db0", OWNER, "reader", None, Some("db0")),
        grant("db0", OWNER, "admin", Some(ADMIN), None),
        grant("db0", ADMIN, "reader", Some(MEMBER), None),
    ]);
    actions.extend(meet("db0", "db1"));
    for name in ["db0", "db1"] {
        actions.push(
            WaitForPeersEvents {
                start: true,
                common: on(name),
                ..Default::default()
            }
            .into(),
        );
    }
    actions.extend([holds_operations("db1", 5), member_reads("db1", &["hello"])]);

    // Apart: the admin revokes the member and grants it again on db0; the
    // member leaves on db1.
    actions.extend(cut(&[("db0", "db1")]));
    actions.extend([
        revoke("db0", ADMIN, "reader", MEMBER),
        grant("db0", ADMIN, "reader", Some(MEMBER), None),
        member_reads("db0", &["hello"]),
        revoke("db1", MEMBER, "reader", MEMBER),
        member_reads("db1", &[]),
    ]);

    // Together: the leave cancels the re-grant it had not seen.
    actions.extend(meet("db0", "db1"));
    for name in ["db0", "db1"] {
        actions.extend([holds_operations(name, 8), judged(name)]);
    }
    for name in ["db0", "db1"] {
        actions.push(member_reads(name, &[]));
    }
    actions.push(
        GetRelationshipOperations {
            policy_id: Text::reference("policy"),
            expected_data: m::nonempty(),
            common: Common {
                capture: captures([("operations", "/operations")]),
                ..as_on("db0", OWNER)
            },
            ..Default::default()
        }
        .into(),
    );
    actions.push(
        GetRelationshipOperations {
            policy_id: Text::reference("policy"),
            expected_data: json!({ "operations": m::r("operations") }),
            common: eventually(as_on("db1", OWNER)),
            ..Default::default()
        }
        .into(),
    );

    // A grant that has seen the leave brings the member back on both.
    actions.push(grant("db0", ADMIN, "reader", Some(MEMBER), None));
    for name in ["db0", "db1"] {
        actions.push(member_reads(name, &["hello"]));
    }
    TestCase {
        id: integration_test::scenario_id!(),
        without_db: true,
        client_types: Some(&[ClientType::InProcess]),
        ..TestCase::from_actions(actions)
    }
    .execute();
}
