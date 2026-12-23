//! A finalizer revoked while it stamps from old state. The owner, on db0,
//! makes the writer a writer and the finalizer a finalizer of the note. Cut
//! off from db0, db1 takes the writer's update and the finalizer's stamp on
//! it. Meanwhile the owner revokes both and stamps the note on db0, having
//! seen the revocations. When the nodes meet, the finalizer's stamp counts
//! on both, from what it pins, and keeps the revoked writer's update; the
//! owner's stamps beside it and after it change nothing. Once a node holds
//! the revocation, the finalizer's own `finalize` there is refused.

use integration_test::actions::{
    Actions, AddDACActorRelationship, AddDoc, DeleteDACActorRelationship, FinalizeDocument,
    UpdateDoc, WaitForPeersEvents,
};
use integration_test::m;
use integration_test::scenario::{captures, Common, Text};
use integration_test::test_case::TestCase;
use integration_test::ClientType;
use serde_json::json;

use super::regrant::{as_on, cut, holds_operations, judged, meet, node, notes_under, on, reads};

const POLICY: &str = r#"
name: notes
resources:
- name: note
  relations:
  - name: reader
    types:
    - actor
  - name: writer
    types:
    - actor
  - name: finalizer
    types:
    - actor
  permissions:
  - name: read
    expr: reader + writer + finalizer
  - name: share
    expr: reader + writer + finalizer
  - name: decrypt
    expr: reader + writer + finalizer
  - name: update
    expr: writer
  - name: finalize
    expr: finalizer
  - name: delete
"#;

const OWNER: u64 = 1;
const WRITER: u64 = 2;
const FINALIZER: u64 = 3;
const NODES: [&str; 2] = ["db0", "db1"];

fn grant(relation: &str, seed: Option<u64>, to_node: Option<&str>) -> Actions {
    AddDACActorRelationship {
        collection: "Notes".into(),
        doc_id: Text::reference("n"),
        relation: relation.into(),
        target_identity_seed: seed,
        target_identity_node: to_node.map(str::to_owned),
        expected_data: json!({ "existedAlready": false }),
        common: as_on("db0", OWNER),
        ..Default::default()
    }
    .into()
}

fn revoke(relation: &str, seed: u64) -> Actions {
    DeleteDACActorRelationship {
        collection: "Notes".into(),
        doc_id: Text::reference("n"),
        relation: relation.into(),
        target_identity_seed: Some(seed),
        expected_data: json!({ "recordFound": true }),
        common: as_on("db0", OWNER),
        ..Default::default()
    }
    .into()
}

fn finalize(node: &str, seed: u64, refused: bool) -> Actions {
    FinalizeDocument {
        collection: "Notes".into(),
        doc_id: Text::reference("n"),
        expected_data: if refused {
            serde_json::Value::Null
        } else {
            json!({ "CID": m::cid() })
        },
        expected_error: refused.then(|| {
            "is refused: its author does not finalize the document in the relationship log"
                .to_owned()
        }),
        common: as_on(node, seed),
    }
    .into()
}

#[test]
#[mantra_macros::req_test("defra.acp.documents.finalize_revoked")]
fn a_stamp_made_before_the_revocation_counts_on_every_node() {
    let mut actions = vec![node("db0", 10), node("db1", 11)];
    for name in NODES {
        actions.extend(notes_under(POLICY, name));
    }
    actions.extend([
        AddDoc {
            collection: "Notes".into(),
            doc_map: Some(json!({ "text": "draft" })),
            common: Common {
                capture: captures([("n", "/docID")]),
                retry: true,
                ..as_on("db0", OWNER)
            },
            ..Default::default()
        }
        .into(),
        grant("reader", None, Some("db1")),
        // The owner's own node is sent the note only while it holds share.
        grant("reader", None, Some("db0")),
        grant("writer", Some(WRITER), None),
        grant("finalizer", Some(FINALIZER), None),
    ]);
    actions.extend(meet("db0", "db1"));
    for name in NODES {
        actions.push(
            WaitForPeersEvents {
                start: true,
                common: on(name),
                ..Default::default()
            }
            .into(),
        );
    }
    actions.extend([holds_operations("db1", 5), reads("db1", "draft")]);

    // db1, alone, takes the writer's update and the finalizer's stamp on it,
    // both pinning the grants.
    actions.extend(cut(&[("db0", "db1")]));
    actions.extend([
        UpdateDoc {
            collection: "Notes".into(),
            doc_id: Text::reference("n"),
            doc_map: json!({ "text": "by the writer" }),
            common: Common {
                retry: true,
                ..as_on("db1", WRITER)
            },
            ..Default::default()
        }
        .into(),
        finalize("db1", FINALIZER, false),
        reads("db1", "by the writer"),
    ]);

    // The owner revokes both and stamps the note, having seen it; the
    // finalizer is refused on db0 from then on.
    actions.extend([
        revoke("finalizer", FINALIZER),
        revoke("writer", WRITER),
        holds_operations("db0", 7),
        finalize("db0", OWNER, false),
        finalize("db0", FINALIZER, true),
        reads("db0", "draft"),
    ]);

    // They meet: the stamp from before the revocation counts on both, and
    // keeps the writer's update, beside the owner's stamp.
    actions.extend(meet("db0", "db1"));
    for name in NODES {
        actions.extend([holds_operations(name, 7), judged(name)]);
    }
    for name in NODES {
        actions.push(reads(name, "by the writer"));
    }

    // The finalizer, now holding its revocation on db1 too, is refused
    // there; the owner's later stamp on everything changes nothing.
    actions.extend([
        finalize("db1", FINALIZER, true),
        finalize("db0", OWNER, false),
    ]);
    for name in NODES {
        actions.extend([judged(name), reads(name, "by the writer")]);
    }
    TestCase {
        id: integration_test::scenario_id!(),
        without_db: true,
        client_types: Some(&[ClientType::InProcess]),
        ..TestCase::from_actions(actions)
    }
    .execute();
}
