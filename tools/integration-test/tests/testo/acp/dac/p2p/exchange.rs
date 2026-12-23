//! Document policies exchanged between nodes: the relationship log goes with
//! the documents to the peers a node replicates them with, a block waits for
//! the operations it pins, and two nodes that worked apart converge on
//! relationships and documents in both directions.
//!
//! Every actor here signs with a key the node it acts on holds: a peer
//! refuses what a node attests for a caller whose key it does not hold.

use integration_test::actions::{
    Actions, AddCollection, AddDACActorRelationship, AddDACPolicy, AddDoc, AddReplicator,
    AwaitJudgements, ConnectPeers, DeleteDACActorRelationship, DisconnectPeers, FinalizeDocument,
    GetRelationshipOperations, NewNode, Request, SyncDocs, UpdateDoc, WaitForPeersEvents,
};
use integration_test::m;
use integration_test::scenario::{captures, Common, Eventually, Text};
use integration_test::test_case::TestCase;
use integration_test::ClientType;
use serde_json::{json, Value};

/// Notes with writers, finalizers and readers; the owner does everything.
const POLICY: &str = r#"
name: notes
resources:
- name: note
  relations:
  - name: writer
    types:
    - actor
  - name: finalizer
    types:
    - actor
  - name: reader
    types:
    - actor
  permissions:
  - name: read
    expr: writer + finalizer + reader
  - name: share
    expr: writer + finalizer + reader
  - name: decrypt
    expr: writer + finalizer + reader
  - name: update
    expr: writer
  - name: finalize
    expr: finalizer
  - name: delete
"#;

/// The policy owner and collection owner.
const OWNER: u64 = 1;
/// A writer the owner grants on one node and who writes on another.
const WRITER: u64 = 2;

fn on(node: &str) -> Common {
    Common {
        node: Some(node.into()),
        ..Default::default()
    }
}

fn as_on(node: &str, seed: u64) -> Common {
    Common {
        identity_seed: Some(seed),
        ..on(node)
    }
}

fn eventually() -> Option<Eventually> {
    Some(Eventually {
        timeout_millis: Some(30_000),
        interval_millis: Some(100),
    })
}

fn node(name: &str, seed: u64) -> Actions {
    NewNode {
        node_identity_seed: Some(seed),
        network: true,
        with_identity: true,
        enable_signing: true,
        common: on(name),
        ..Default::default()
    }
    .into()
}

/// On `node` the owner publishes the policy and defines `Notes`: the same
/// records, and so the same policy and collection, on every node.
fn notes_on(node: &str) -> Vec<Actions> {
    let policy = format!("policy_{node}");
    vec![
        AddDACPolicy {
            policy: POLICY.into(),
            expected_data: json!({ "policyID": m::nonempty_string() }),
            common: Common {
                capture: captures([(policy.as_str(), "/policyID")]),
                ..as_on(node, OWNER)
            },
            ..Default::default()
        }
        .into(),
        AddCollection {
            sdl: Text::concat([
                Text::from(r#"type Notes @policy(id: ""#),
                Text::reference(&policy),
                Text::from(r#"", resource: "note") { text: String }"#),
            ]),
            common: as_on(node, OWNER),
            ..Default::default()
        }
        .into(),
        WaitForPeersEvents {
            start: true,
            common: on(node),
            ..Default::default()
        }
        .into(),
    ]
}

fn add_note(node: &str, text: &str) -> Actions {
    AddDoc {
        collection: "Notes".into(),
        doc_map: Some(json!({ "text": text })),
        common: Common {
            capture: captures([("n", "/docID")]),
            retry: true,
            ..as_on(node, OWNER)
        },
        ..Default::default()
    }
    .into()
}

fn grant(node: &str, relation: &str, seed: Option<u64>, to_node: Option<&str>) -> Actions {
    AddDACActorRelationship {
        collection: "Notes".into(),
        doc_id: Text::reference("n"),
        relation: relation.into(),
        target_identity_seed: seed,
        target_identity_node: to_node.map(str::to_owned),
        expected_data: json!({ "existedAlready": false }),
        common: as_on(node, OWNER),
        ..Default::default()
    }
    .into()
}

fn revoke(node: &str, relation: &str, seed: u64) -> Actions {
    DeleteDACActorRelationship {
        collection: "Notes".into(),
        doc_id: Text::reference("n"),
        relation: relation.into(),
        target_identity_seed: Some(seed),
        expected_data: json!({ "recordFound": true }),
        common: as_on(node, OWNER),
        ..Default::default()
    }
    .into()
}

fn write(node: &str, seed: u64, text: &str) -> Actions {
    UpdateDoc {
        collection: "Notes".into(),
        doc_id: Text::reference("n"),
        doc_map: json!({ "text": text }),
        common: Common {
            retry: true,
            ..as_on(node, seed)
        },
        ..Default::default()
    }
    .into()
}

fn stamp(node: &str) -> Actions {
    FinalizeDocument {
        collection: "Notes".into(),
        doc_id: Text::reference("n"),
        expected_data: json!({ "CID": m::cid() }),
        expected_error: None,
        common: as_on(node, OWNER),
    }
    .into()
}

/// `seed` on `node` reads the notes, waiting until they are `texts`.
fn reads(node: &str, seed: u64, texts: &[&str]) -> Actions {
    let notes: Vec<Value> = texts.iter().map(|text| json!({ "text": text })).collect();
    Request {
        request: "query { Notes { text } }".into(),
        expected_data: json!({ "Notes": notes }),
        common: Common {
            eventually: eventually(),
            ..as_on(node, seed)
        },
        ..Default::default()
    }
    .into()
}

/// `node` holds `count` operations of the policy, waiting until it does.
fn holds_operations(node: &str, count: u64) -> Actions {
    GetRelationshipOperations {
        policy_id: Text::reference(&format!("policy_{node}")),
        expected_data: json!({ "operations": m::length(count) }),
        common: Common {
            eventually: eventually(),
            ..as_on(node, OWNER)
        },
        ..Default::default()
    }
    .into()
}

/// `node` holds `count` composite blocks of the note, void ones included,
/// waiting until it does.
fn holds_blocks(node: &str, count: u64) -> Actions {
    Request {
        request: Text::concat([
            Text::from(r#"query { _commits(docID: ""#),
            Text::reference("n"),
            Text::from(r#"", showVoid: true, filter: {fieldName: {_eq: "_C"}}) { cid } }"#),
        ]),
        expected_data: json!({ "_commits": m::length(count) }),
        common: Common {
            eventually: eventually(),
            ..as_on(node, OWNER)
        },
        ..Default::default()
    }
    .into()
}

fn judged(node: &str) -> Actions {
    AwaitJudgements {
        common: on(node),
        ..Default::default()
    }
    .into()
}

fn connect(from: &str, to: &str) -> Actions {
    ConnectPeers {
        target: to.into(),
        common: on(from),
        ..Default::default()
    }
    .into()
}

fn replicate(from: &str, to: &str) -> Actions {
    AddReplicator {
        target: to.into(),
        common: on(from),
        ..Default::default()
    }
    .into()
}

fn run(actions: Vec<Actions>) {
    TestCase {
        id: integration_test::scenario_id!(),
        without_db: true,
        client_types: Some(&[ClientType::InProcess]),
        ..TestCase::from_actions(actions)
    }
    .execute();
}

/// db0 replicates to db1: the note goes with the policy's log, so db1 knows
/// its owner and its readers. Neither node defined anything the other sent.
#[test]
#[mantra_macros::req_test("defra.acp.exchange.peers")]
#[mantra_macros::req_test("defra.acp.exchange.bundle")]
fn a_replica_receives_the_policys_log_with_the_documents() {
    let mut actions = vec![node("db0", 10), node("db1", 11)];
    actions.extend(notes_on("db0"));
    actions.extend(notes_on("db1"));
    actions.extend([
        add_note("db0", "shared"),
        grant("db0", "reader", Some(3), None),
        grant("db0", "reader", None, Some("db1")),
        connect("db1", "db0"),
        replicate("db0", "db1"),
        holds_operations("db1", 3),
        reads("db1", OWNER, &["shared"]),
        reads("db1", 3, &["shared"]),
        reads("db1", 4, &[]),
    ]);
    run(actions);
}

/// A write by a grantee reaches a node before the grant does: db1 learns the
/// grant from db0 and writes; db2, which holds none of the policy's log,
/// pulls the note from db1. The write is held back on db2 until db2, having
/// received a block of the policy from db1, exchanges the policy with it;
/// then it counts. (That it waits in between is checked where the order can
/// be held still: `access::documents::a_block_pinning_an_unheld_operation_is_held_back_and_released_when_it_arrives`.)
#[test]
#[mantra_macros::req_test("defra.acp.exchange.waiting")]
fn a_write_that_arrives_before_its_grant_waits_and_then_counts() {
    let mut actions = vec![node("db0", 10), node("db1", 11), node("db2", 12)];
    for name in ["db0", "db1", "db2"] {
        actions.extend(notes_on(name));
    }
    actions.extend([
        add_note("db0", "draft"),
        grant("db0", "writer", Some(WRITER), None),
        grant("db0", "reader", None, Some("db1")),
        grant("db0", "reader", None, Some("db2")),
        connect("db1", "db0"),
        replicate("db0", "db1"),
        reads("db1", WRITER, &["draft"]),
        write("db1", WRITER, "by the writer"),
        connect("db2", "db1"),
        SyncDocs {
            collection: "Notes".into(),
            doc_ids: vec![Text::reference("n")],
            concurrency: 1,
            common: on("db2"),
            ..Default::default()
        }
        .into(),
        holds_operations("db2", 4),
        judged("db2"),
        reads("db2", OWNER, &["by the writer"]),
        reads("db2", WRITER, &["by the writer"]),
    ]);
    run(actions);
}

/// Demo: two nodes that worked apart converge. The owner grants a writer on
/// db0; the writer writes on db1 and the owner stamps it. The nodes part:
/// the owner revokes the writer on db0 while the writer writes again on db1.
/// Once they meet again, both hold the revocation, the stamped write stays
/// and the tentative one is undone on both.
#[test]
#[mantra_macros::req_test("defra.acp.exchange.converge")]
fn two_nodes_that_worked_apart_converge_on_relationships_and_documents() {
    let mut actions = vec![node("db0", 10), node("db1", 11)];
    actions.extend(notes_on("db0"));
    actions.extend(notes_on("db1"));
    actions.extend([
        add_note("db0", "draft"),
        grant("db0", "writer", Some(WRITER), None),
        grant("db0", "reader", None, Some("db1")),
        grant("db0", "reader", None, Some("db0")),
        connect("db1", "db0"),
        replicate("db0", "db1"),
        replicate("db1", "db0"),
        reads("db1", WRITER, &["draft"]),
        write("db1", WRITER, "seen"),
        reads("db0", OWNER, &["seen"]),
        stamp("db0"),
        holds_blocks("db1", 3),
        holds_operations("db1", 4),
        DisconnectPeers {
            targets: vec!["db0".into()],
            common: on("db1"),
            ..Default::default()
        }
        .into(),
        revoke("db0", "writer", WRITER),
        write("db1", WRITER, "unseen"),
        reads("db1", WRITER, &["unseen"]),
        connect("db1", "db0"),
        holds_operations("db1", 5),
        holds_operations("db0", 5),
        judged("db0"),
        judged("db1"),
        reads("db0", OWNER, &["seen"]),
        reads("db1", OWNER, &["seen"]),
    ]);
    run(actions);
}

/// A stamp is pushed to a replica as a write is: db1 holds it while
/// connected, before anything else is written, and counts the writer's
/// write as stamped.
#[test]
#[mantra_macros::req_test("defra.acp.documents.stamp_sent")]
fn a_stamp_reaches_a_replica_without_a_later_write() {
    let mut actions = vec![node("db0", 10), node("db1", 11)];
    actions.extend(notes_on("db0"));
    actions.extend(notes_on("db1"));
    actions.extend([
        add_note("db0", "draft"),
        grant("db0", "writer", Some(WRITER), None),
        grant("db0", "reader", None, Some("db1")),
        // The owner's own node is sent the writer's update only while it
        // holds share.
        grant("db0", "reader", None, Some("db0")),
        connect("db1", "db0"),
        replicate("db0", "db1"),
        replicate("db1", "db0"),
        reads("db1", WRITER, &["draft"]),
        write("db1", WRITER, "seen"),
        reads("db0", OWNER, &["seen"]),
        stamp("db0"),
        holds_blocks("db1", 3),
        reads("db1", OWNER, &["seen"]),
    ]);
    run(actions);
}

/// An editor besides the writer.
const EDITOR: u64 = 3;

fn sync_note(node: &str) -> Actions {
    SyncDocs {
        collection: "Notes".into(),
        doc_ids: vec![Text::reference("n")],
        concurrency: 1,
        common: on(node),
        ..Default::default()
    }
    .into()
}

fn disconnect(from: &str, to: &str) -> Actions {
    DisconnectPeers {
        targets: vec![to.into()],
        common: on(from),
        ..Default::default()
    }
    .into()
}

/// The revision scenario's order, on db1: the writer, cut off, writes w2 on
/// w1 while the owner revokes it and an editor who saw the revocation writes
/// e1 on w1 on db2. db1 takes in the revocation first and judges it (w1 and
/// w2 stop counting: db1 reads the draft), and only then e1, at w2's height.
/// db1 reads e1, as db0 and db2 do.
#[test]
#[mantra_macros::req_test("defra.acp.documents.order")]
fn a_node_that_judged_a_revocation_before_a_concurrent_write_reads_what_its_peers_read() {
    let mut actions = vec![node("db0", 10), node("db1", 11), node("db2", 12)];
    for name in ["db0", "db1", "db2"] {
        actions.extend(notes_on(name));
    }
    actions.extend([
        add_note("db0", "draft"),
        grant("db0", "writer", Some(WRITER), None),
        grant("db0", "writer", Some(EDITOR), None),
        grant("db0", "reader", None, Some("db0")),
        grant("db0", "reader", None, Some("db1")),
        grant("db0", "reader", None, Some("db2")),
        connect("db1", "db0"),
        replicate("db0", "db1"),
        replicate("db1", "db0"),
        reads("db1", WRITER, &["draft"]),
        write("db1", WRITER, "w1"),
        reads("db0", OWNER, &["w1"]),
        disconnect("db1", "db0"),
        revoke("db0", "writer", WRITER),
        judged("db0"),
        reads("db0", OWNER, &["draft"]),
        connect("db2", "db0"),
        sync_note("db2"),
        holds_operations("db2", 7),
        judged("db2"),
        reads("db2", OWNER, &["draft"]),
        disconnect("db2", "db0"),
        write("db2", EDITOR, "e1"),
        write("db1", WRITER, "w2"),
        reads("db1", WRITER, &["w2"]),
        connect("db1", "db0"),
        holds_operations("db1", 7),
        judged("db1"),
        reads("db1", OWNER, &["draft"]),
        connect("db1", "db2"),
        sync_note("db1"),
        judged("db1"),
        reads("db1", OWNER, &["e1"]),
        reads("db2", OWNER, &["e1"]),
    ]);
    run(actions);
}
