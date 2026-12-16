//! The eventually consistent access control demo: three nodes, each acting
//! under its own node identity, share a document under a policy, part, keep
//! working while apart (writes, a stamp, a revocation, a grant, a policy
//! revision and a bump), disagree, then meet again and converge on the same
//! relationships, the same policy revision and the same document.
//!
//! - O owns the policy, the collection and the note.
//! - W is granted `writer`; it is cut off and keeps writing.
//! - F is a finalizer, and is granted `writer` while W is away.
//!
//! Run it with:
//! `DEFRA_CLIENT=in-process cargo nextest run -p integration-test --test testo -E 'test(/eventually_consistent_demo/)'`

use integration_test::actions::{
    Actions, AddCollection, AddDACActorRelationship, AddDACPolicy, AddDoc, AddReplicator,
    AwaitJudgements, BumpCollection, ConnectPeers, DeleteDACActorRelationship, DeleteReplicator,
    DisconnectPeers, FinalizeDocument, GetCollections, GetDACPolicyRevisions,
    GetRelationshipOperations, NewNode, ObserveAccessWaits, PublishDACPolicyRevision, Request,
    SetActiveCollectionVersion, SyncCollectionVersions, UpdateDoc, WaitForPeersEvents,
};
use integration_test::m;
use integration_test::scenario::identity::NODE_IDENTITY_BASE;
use integration_test::scenario::{captures, Common, Eventually, Text};
use integration_test::test_case::TestCase;
use integration_test::ClientType;
use serde_json::{json, Value};

const O: &str = "owner";
const W: &str = "writer";
const F: &str = "finalizer";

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
  permissions:
  - name: read
    expr: writer + finalizer
  - name: update
    expr: writer
  - name: finalize
    expr: finalizer
  - name: delete
"#;

/// The revision O publishes while W is away: a `reviewer` who reads.
const REVISION: &str = r#"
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
  - name: reviewer
    types:
    - actor
  permissions:
  - name: read
    expr: writer + finalizer + reviewer
  - name: update
    expr: writer
  - name: finalize
    expr: finalizer
  - name: delete
"#;

/// Each node's identity seed.
fn seed(node: &str) -> u64 {
    match node {
        O => 20,
        W => 21,
        _ => 22,
    }
}

/// `node` acting as its own node identity.
fn as_node(node: &str) -> Common {
    Common {
        node: Some(node.into()),
        identity_seed: Some(NODE_IDENTITY_BASE + seed(node)),
        ..Default::default()
    }
}

/// `node` acting with no identity.
fn on(node: &str) -> Common {
    Common {
        node: Some(node.into()),
        ..Default::default()
    }
}

fn eventually(common: Common) -> Common {
    Common {
        eventually: Some(Eventually {
            timeout_millis: Some(30_000),
            interval_millis: Some(100),
        }),
        ..common
    }
}

fn start(node: &str) -> Actions {
    NewNode {
        node_identity_seed: Some(seed(node)),
        network: true,
        with_identity: true,
        enable_signing: true,
        common: on(node),
        ..Default::default()
    }
    .into()
}

/// O publishes the policy and defines `Notes`; W and F take the signed
/// definition from O, and the policy's records with it.
fn define() -> Vec<Actions> {
    let mut actions: Vec<Actions> = vec![
        AddDACPolicy {
            policy: POLICY.into(),
            expected_data: json!({ "policyID": m::nonempty_string() }),
            common: Common {
                capture: captures([("policy", "/policyID")]),
                ..as_node(O)
            },
            ..Default::default()
        }
        .into(),
        AddCollection {
            sdl: Text::concat([
                Text::from(r#"type Notes @policy(id: ""#),
                Text::reference("policy"),
                Text::from(r#"", resource: "note") { text: String }"#),
            ]),
            common: as_node(O),
            ..Default::default()
        }
        .into(),
        GetCollections {
            collection_name: Some("Notes".into()),
            filtered: true,
            common: Common {
                capture: captures([("version", "/collections/0/VersionID")]),
                ..on(O)
            },
            ..Default::default()
        }
        .into(),
    ];
    for node in [W, F] {
        actions.extend([
            connect(node, O),
            SyncCollectionVersions {
                version_ids: vec![Text::reference("version")],
                common: on(node),
                ..Default::default()
            }
            .into(),
            SetActiveCollectionVersion {
                version_id: Text::reference("version"),
                common: on(node),
                ..Default::default()
            }
            .into(),
        ]);
    }
    for node in [O, W, F] {
        actions.push(
            WaitForPeersEvents {
                start: true,
                common: on(node),
                ..Default::default()
            }
            .into(),
        );
    }
    actions
}

fn connect(from: &str, to: &str) -> Actions {
    ConnectPeers {
        target: to.into(),
        common: on(from),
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

/// `from` stops pushing to `to`.
fn unreplicate(from: &str, to: &str) -> Actions {
    DeleteReplicator {
        target: to.into(),
        common: on(from),
        ..Default::default()
    }
    .into()
}

/// W leaves: no replicator to or from it, no connection.
fn part() -> Vec<Actions> {
    vec![
        unreplicate(W, O),
        unreplicate(W, F),
        unreplicate(O, W),
        unreplicate(F, W),
        disconnect(W, O),
        disconnect(W, F),
        WaitForPeersEvents {
            stays_disconnected: Some(vec![O.into(), F.into()]),
            millis: Some(500),
            common: on(W),
            ..Default::default()
        }
        .into(),
    ]
}

/// W meets `peer` again, both pushing to each other.
fn meet(peer: &str) -> Vec<Actions> {
    vec![connect(W, peer), replicate(W, peer), replicate(peer, W)]
}

/// `from` pushes the documents it writes to `to`.
fn replicate(from: &str, to: &str) -> Actions {
    AddReplicator {
        target: to.into(),
        common: on(from),
        ..Default::default()
    }
    .into()
}

fn grant(relation: &str, to: &str) -> Actions {
    AddDACActorRelationship {
        collection: "Notes".into(),
        doc_id: Text::reference("n"),
        relation: relation.into(),
        target_identity_node: Some(to.into()),
        expected_data: json!({ "existedAlready": false }),
        common: as_node(O),
        ..Default::default()
    }
    .into()
}

fn revoke(relation: &str, from: u64) -> Actions {
    DeleteDACActorRelationship {
        collection: "Notes".into(),
        doc_id: Text::reference("n"),
        relation: relation.into(),
        target_identity_seed: Some(from),
        expected_data: json!({ "recordFound": true }),
        common: as_node(O),
        ..Default::default()
    }
    .into()
}

fn write(node: &str, text: &str) -> Actions {
    UpdateDoc {
        collection: "Notes".into(),
        doc_id: Text::reference("n"),
        doc_map: json!({ "text": text }),
        common: Common {
            retry: true,
            ..as_node(node)
        },
        ..Default::default()
    }
    .into()
}

/// `node` reads the note as `text`, waiting until it does.
fn reads(node: &str, text: &str) -> Actions {
    Request {
        request: "query { Notes { text } }".into(),
        expected_data: json!({ "Notes": [{ "text": text }] }),
        common: eventually(as_node(node)),
        ..Default::default()
    }
    .into()
}

/// `node` holds `count` relationship operations of the policy.
fn holds_operations(node: &str, count: u64) -> Actions {
    GetRelationshipOperations {
        policy_id: Text::reference("policy"),
        expected_data: json!({ "operations": m::length(count) }),
        common: eventually(as_node(node)),
        ..Default::default()
    }
    .into()
}

/// `node` holds `count` revisions of the policy.
fn holds_revisions(node: &str, count: u64) -> Actions {
    GetDACPolicyRevisions {
        policy_id: Text::reference("policy"),
        expected_data: json!({ "revisions": m::length(count) }),
        common: eventually(as_node(node)),
        ..Default::default()
    }
    .into()
}

/// `node` holds both revisions, the one O published while W was away the
/// current one.
fn revised(node: &str) -> Actions {
    GetDACPolicyRevisions {
        policy_id: Text::reference("policy"),
        expected_data: json!({ "revisions": m::unordered(json!([
            m::object(json!({ "State": "inForce" })),
            m::object(json!({ "CID": m::r("revision"), "State": "current" })),
        ])) }),
        common: eventually(as_node(node)),
        ..Default::default()
    }
    .into()
}

/// Whether each of the note's composite commits counts on `node`, in any
/// order: `true` for a void one.
fn verdicts(node: &str, void: &[bool]) -> Actions {
    let commits: Vec<Value> = void.iter().map(|void| json!({ "void": void })).collect();
    Request {
        request: Text::concat([
            Text::from(r#"query { _commits(docID: ""#),
            Text::reference("n"),
            Text::from(r#"", showVoid: true, filter: {fieldName: {_eq: "_C"}}) { void } }"#),
        ]),
        expected_data: json!({ "_commits": m::unordered(json!(commits)) }),
        common: eventually(as_node(node)),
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

/// Everything up to the moment the nodes meet again.
fn apart() -> Vec<Actions> {
    let mut actions = vec![start(O), start(W), start(F)];
    actions.extend(define());
    actions.extend([
        // Collaboration: O creates the note, W writes, everyone sees it.
        AddDoc {
            collection: "Notes".into(),
            doc_map: Some(json!({ "text": "draft" })),
            common: Common {
                capture: captures([("n", "/docID")]),
                retry: true,
                ..as_node(O)
            },
            ..Default::default()
        }
        .into(),
        grant("writer", W),
        grant("finalizer", F),
        connect(F, W),
        replicate(O, W),
        replicate(O, F),
        replicate(W, O),
        replicate(W, F),
        replicate(F, O),
        replicate(F, W),
        reads(W, "draft"),
        write(W, "w1"),
        reads(O, "w1"),
        reads(F, "w1"),
    ]);
    actions.extend(part());
    actions.extend([
        write(W, "w2"),
        // O stamps W's first write, revokes W, grants F, revises the policy.
        FinalizeDocument {
            collection: "Notes".into(),
            doc_id: Text::reference("n"),
            expected_data: json!({ "CID": m::cid() }),
            expected_error: None,
            common: as_node(O),
        }
        .into(),
        revoke("writer", NODE_IDENTITY_BASE + seed(W)),
        grant("writer", F),
        holds_operations(F, 5),
        write(F, "f1"),
        PublishDACPolicyRevision {
            policy_id: Text::reference("policy"),
            follows: None,
            policy: REVISION.into(),
            expected_data: m::object(json!({ "CID": m::cid() })),
            common: Common {
                capture: captures([("revision", "/CID")]),
                ..as_node(O)
            },
            ..Default::default()
        }
        .into(),
        BumpCollection {
            collection: "Notes".into(),
            revision: Some(Text::reference("revision")),
            expected_data: Value::Null,
            expected_error: None,
            common: as_node(O),
        }
        .into(),
        grant("reviewer", W),
        // W, not knowing, writes again.
        write(W, "w3"),
        // Diverged: each side sees its own view.
        reads(O, "f1"),
        reads(F, "f1"),
        reads(W, "w3"),
        holds_revisions(O, 2),
        holds_revisions(W, 1),
    ]);
    actions
}

/// The nodes met again: every node holds the same relationships and
/// revisions, W's stamped write stays, its writes after the revocation it
/// had not seen are undone, and F's write counts.
fn converged() -> Vec<Actions> {
    let mut actions = Vec::new();
    for node in [O, W, F] {
        actions.extend([
            holds_operations(node, 7),
            revised(node),
            judged(node),
            reads(node, "f1"),
        ]);
    }
    // The create, w1, O's stamp and f1 count; w2 and w3, which W wrote
    // without seeing the revocation, are void.
    for node in [O, W, F] {
        actions.push(verdicts(node, &[false, false, false, false, true, true]));
    }
    actions
}

/// How many received blocks `node` has held back so far, captured as
/// `held`.
fn held_so_far(node: &str) -> Actions {
    ObserveAccessWaits {
        common: Common {
            capture: captures([("held", "/held")]),
            ..on(node)
        },
        ..Default::default()
    }
    .into()
}

/// `node` held back more received blocks since `held_so_far`: something
/// arrived before what it depends on, waited, and was let go once that came.
fn waited(node: &str) -> Actions {
    ObserveAccessWaits {
        expected_data: json!({ "held": m::not(m::r("held")) }),
        common: on(node),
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

/// W meets F first: F's write, pinning O's grant to F, reaches W before
/// O's operations do, and waits for them.
#[test]
#[mantra_macros::req_test("defra.acp.exchange.converge")]
#[mantra_macros::req_test("defra.acp.exchange.waiting")]
fn eventually_consistent_demo_writer_meets_the_finalizer_first() {
    let mut actions = apart();
    actions.push(held_so_far(W));
    actions.extend(meet(F));
    actions.push(reads(W, "f1"));
    actions.extend(meet(O));
    actions.extend(converged());
    actions.push(waited(W));
    run(actions);
}

/// W meets O first: the policy revision, the bump and the revocation reach
/// W from O, then F's write from F.
#[test]
#[mantra_macros::req_test("defra.acp.exchange.converge")]
#[mantra_macros::req_test("defra.acp.exchange.waiting")]
fn eventually_consistent_demo_writer_meets_the_owner_first() {
    let mut actions = apart();
    actions.extend(meet(O));
    actions.push(holds_revisions(W, 2));
    actions.extend(meet(F));
    actions.extend(converged());
    run(actions);
}
