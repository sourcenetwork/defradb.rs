//! A policy fork between nodes. The owner holds one key on db0 and db1.
//! Cut off from db1 and db2, db0 publishes a revision adding viewers, bumps
//! `Notes` to it and makes a viewer; db1 publishes one adding editors,
//! bumps to it and makes an editor, who writes the note; db2 takes db1's
//! side in. When they meet, every node holds both sides and, whichever side
//! won and wherever it arrived late, shows the same revisions, the same
//! relationship log and the same note. In the first test the editors' side
//! wins, so db0's bump stops having effect and its viewer stops reading. In
//! the second it loses: the editor's write is kept, refused, on every node,
//! whether the node counted it first or not, and the owner writes and stamps
//! the note on the nodes that counted it.

use integration_test::actions::{
    Actions, AddCollection, AddDACActorRelationship, AddDACPolicy, AddDoc, AddReplicator,
    AwaitJudgements, BumpCollection, ConnectPeers, DeleteReplicator, DisconnectPeers,
    FinalizeDocument, GetDACPolicyRevisions, GetRelationshipOperations, NewNode,
    ObserveDocumentBlocks, PublishDACPolicyRevision, Request, UpdateDoc, WaitForPeersEvents,
};
use integration_test::m;
use integration_test::scenario::{captures, Common, Eventually, Text};
use integration_test::test_case::TestCase;
use integration_test::ClientType;
use serde_json::json;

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
  permissions:
  - name: read
    expr: reader + writer
  - name: share
    expr: reader + writer
  - name: decrypt
    expr: reader + writer
  - name: finalize
  - name: update
    expr: writer
  - name: delete
"#;

/// db0's side: a `viewer` who reads.
const VIEWERS: &str = r#"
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
  - name: viewer
    types:
    - actor
  permissions:
  - name: read
    expr: reader + writer + viewer
  - name: share
    expr: reader + writer + viewer
  - name: decrypt
    expr: reader + writer + viewer
  - name: finalize
  - name: update
    expr: writer
  - name: delete
"#;

/// db1's side: an `editor` who reads and writes.
const EDITORS: &str = r#"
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
  - name: editor
    types:
    - actor
  permissions:
  - name: read
    expr: reader + writer + editor
  - name: share
    expr: reader + writer + editor
  - name: decrypt
    expr: reader + writer + editor
  - name: finalize
  - name: update
    expr: writer + editor
  - name: delete
"#;

const OWNER: u64 = 1;
const EDITOR: u64 = 3;
const VIEWER: u64 = 4;
const NODES: [&str; 3] = ["db0", "db1", "db2"];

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

fn eventually(common: Common) -> Common {
    Common {
        eventually: Some(Eventually {
            timeout_millis: Some(30_000),
            interval_millis: Some(100),
        }),
        ..common
    }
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

/// The owner publishes the policy and defines `Notes` on `node`: the same
/// records, so the same policy and collection, on every node.
fn notes_on(node: &str) -> Vec<Actions> {
    vec![
        if node == "db0" {
            AddDACPolicy {
                policy: POLICY.into(),
                expected_data: json!({ "policyID": m::nonempty_string() }),
                common: Common {
                    capture: captures([("policy", "/policyID")]),
                    ..as_on(node, OWNER)
                },
                ..Default::default()
            }
        } else {
            AddDACPolicy {
                policy: POLICY.into(),
                expected_data: json!({ "policyID": m::r("policy") }),
                common: as_on(node, OWNER),
                ..Default::default()
            }
        }
        .into(),
        AddCollection {
            sdl: Text::concat([
                Text::from(r#"type Notes @policy(id: ""#),
                Text::reference("policy"),
                Text::from(r#"", resource: "note") { text: String }"#),
            ]),
            common: as_on(node, OWNER),
            ..Default::default()
        }
        .into(),
    ]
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

/// On `node` the owner publishes `text` following the genesis, bumps
/// `Notes` to it, and grants `relation` to `seed`.
fn side(node: &str, text: &str, relation: &str, seed: u64) -> Vec<Actions> {
    vec![
        PublishDACPolicyRevision {
            policy_id: Text::reference("policy"),
            follows: None,
            policy: text.into(),
            expected_data: m::object(json!({ "CID": m::cid() })),
            common: as_on(node, OWNER),
            ..Default::default()
        }
        .into(),
        BumpCollection {
            collection: "Notes".into(),
            revision: None,
            expected_data: m::object(json!({ "Operation": m::cid() })),
            common: as_on(node, OWNER),
            ..Default::default()
        }
        .into(),
        grant(node, relation, Some(seed), None),
    ]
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

fn replicate(from: &str, to: &str) -> Actions {
    AddReplicator {
        target: to.into(),
        common: on(from),
        ..Default::default()
    }
    .into()
}

fn unreplicate(from: &str, to: &str) -> Actions {
    DeleteReplicator {
        target: to.into(),
        common: on(from),
        ..Default::default()
    }
    .into()
}

fn reads(node: &str, seed: u64, text: &str) -> Actions {
    Request {
        request: "query { Notes { text } }".into(),
        expected_data: json!({ "Notes": [{ "text": text }] }),
        common: eventually(as_on(node, seed)),
        ..Default::default()
    }
    .into()
}

fn reads_nothing(node: &str, seed: u64) -> Actions {
    Request {
        request: "query { Notes { text } }".into(),
        expected_data: json!({ "Notes": [] }),
        common: eventually(as_on(node, seed)),
        ..Default::default()
    }
    .into()
}

fn holds_operations(node: &str, count: u64) -> Actions {
    GetRelationshipOperations {
        policy_id: Text::reference("policy"),
        expected_data: json!({ "operations": m::length(count) }),
        common: eventually(as_on(node, OWNER)),
        ..Default::default()
    }
    .into()
}

fn holds_revisions(node: &str, count: u64) -> Actions {
    GetDACPolicyRevisions {
        policy_id: Text::reference("policy"),
        expected_data: json!({ "revisions": m::length(count) }),
        common: eventually(as_on(node, OWNER)),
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

/// What db0 shows, captured to compare the other nodes with.
fn shown_on_db0() -> Vec<Actions> {
    vec![
        GetDACPolicyRevisions {
            policy_id: Text::reference("policy"),
            expected_data: json!({ "revisions": [
                m::object(json!({ "State": "inForce" })),
                m::object(json!({ "State": "current", "Forked": true })),
                m::object(json!({ "State": "void", "Forked": true })),
            ] }),
            common: Common {
                capture: captures([("revisions", "/revisions")]),
                ..eventually(as_on("db0", OWNER))
            },
            ..Default::default()
        }
        .into(),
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
        Request {
            request: "query { Notes { text } }".into(),
            expected_data: m::nonempty(),
            common: Common {
                capture: captures([("notes", "/data/Notes")]),
                ..as_on("db0", OWNER)
            },
            ..Default::default()
        }
        .into(),
    ]
}

/// `node` shows what db0 does.
fn shows_what_db0_shows(node: &str) -> Vec<Actions> {
    vec![
        GetDACPolicyRevisions {
            policy_id: Text::reference("policy"),
            expected_data: json!({ "revisions": m::r("revisions") }),
            common: eventually(as_on(node, OWNER)),
            ..Default::default()
        }
        .into(),
        GetRelationshipOperations {
            policy_id: Text::reference("policy"),
            expected_data: json!({ "operations": m::r("operations") }),
            common: eventually(as_on(node, OWNER)),
            ..Default::default()
        }
        .into(),
        Request {
            request: "query { Notes { text } }".into(),
            expected_data: json!({ "Notes": m::r("notes") }),
            common: eventually(as_on(node, OWNER)),
            ..Default::default()
        }
        .into(),
    ]
}

/// The fork, up to the nodes meeting again and holding every record: db1
/// publishes `editors`, and its editor writes the note.
fn forked(editors: &str) -> Vec<Actions> {
    let mut actions = vec![node("db0", 10), node("db1", 11), node("db2", 12)];
    for name in NODES {
        actions.extend(notes_on(name));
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
        grant("db0", "reader", None, Some("db1")),
        grant("db0", "reader", None, Some("db2")),
        // The owner's own node is sent the note only while it holds share.
        grant("db0", "reader", None, Some("db0")),
        connect("db0", "db1"),
        connect("db0", "db2"),
        connect("db2", "db1"),
    ]);
    for from in NODES {
        for to in NODES {
            if from != to {
                actions.push(replicate(from, to));
            }
        }
    }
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
    actions.extend([
        holds_operations("db1", 4),
        holds_operations("db2", 4),
        reads("db1", OWNER, "draft"),
        reads("db2", OWNER, "draft"),
        unreplicate("db0", "db1"),
        unreplicate("db0", "db2"),
        unreplicate("db1", "db0"),
        unreplicate("db2", "db0"),
        disconnect("db0", "db1"),
        disconnect("db0", "db2"),
        WaitForPeersEvents {
            disconnected: Some(vec!["db1".into(), "db2".into()]),
            common: on("db0"),
            ..Default::default()
        }
        .into(),
        WaitForPeersEvents {
            stays_disconnected: Some(vec!["db1".into(), "db2".into()]),
            millis: Some(500),
            common: on("db0"),
            ..Default::default()
        }
        .into(),
    ]);
    actions.extend(side("db0", VIEWERS, "viewer", VIEWER));
    actions.extend(side("db1", editors, "editor", EDITOR));
    actions.extend([
        reads("db1", EDITOR, "draft"),
        UpdateDoc {
            collection: "Notes".into(),
            doc_id: Text::reference("n"),
            doc_map: json!({ "text": "by the editor" }),
            common: Common {
                retry: true,
                ..as_on("db1", EDITOR)
            },
            ..Default::default()
        }
        .into(),
        holds_operations("db2", 6),
        reads("db2", OWNER, "by the editor"),
        connect("db0", "db1"),
        connect("db0", "db2"),
        replicate("db0", "db1"),
        replicate("db0", "db2"),
        replicate("db1", "db0"),
        replicate("db2", "db0"),
    ]);
    for name in NODES {
        actions.extend([holds_revisions(name, 3), holds_operations(name, 8)]);
    }
    actions
}

#[test]
#[mantra_macros::req_test("defra.acp.exchange.fork")]
#[mantra_macros::req_test("defra.acp.policy_store.fork_rule")]
fn nodes_that_learn_a_fork_in_different_orders_converge() {
    let editors = format!("{EDITORS}# variant 1\n");
    let mut actions = forked(&editors);
    // With these keys and texts the editors' revision has the lower CID:
    // db0 learns the winning side after its own bump to the other one.
    for name in NODES {
        actions.extend([
            judged(name),
            reads(name, OWNER, "by the editor"),
            reads(name, EDITOR, "by the editor"),
            reads_nothing(name, VIEWER),
        ]);
    }
    actions.extend(shown_on_db0());
    actions.extend(shows_what_db0_shows("db1"));
    actions.extend(shows_what_db0_shows("db2"));
    TestCase {
        id: integration_test::scenario_id!(),
        without_db: true,
        client_types: Some(&[ClientType::InProcess]),
        ..TestCase::from_actions(actions)
    }
    .execute();
}

/// The blocks `node` holds of the note, one of them refused: `count` of
/// them, captured as `name`, or the ones captured as `name` before.
fn holds_blocks(node: &str, name: &str, count: Option<u64>) -> Actions {
    ObserveDocumentBlocks {
        collection: "Notes".into(),
        doc_id: Text::reference("n"),
        expected_data: m::object(json!({
            "blocks": count.map_or_else(|| m::r(name), m::length),
            "refused": 1,
        })),
        common: Common {
            capture: if count.is_some() {
                captures([(name, "/blocks")])
            } else {
                Default::default()
            },
            ..eventually(on(node))
        },
    }
    .into()
}

/// The editors' side loses: its text, with this comment, has the higher CID.
/// The editor's write counted on db1 and db2 before they learnt the viewers'
/// side, and reaches db0, which knew it, refused. Every node then holds it,
/// refused, and nothing else differs. The owner writes the note on db1 and
/// stamps it on db2, and both count everywhere.
#[test]
#[mantra_macros::req_test("defra.acp.documents.refused_kept")]
#[mantra_macros::req_test("defra.acp.exchange.fork")]
fn a_write_refused_under_the_winning_side_is_kept_everywhere_and_the_owner_writes_on() {
    let editors = format!("{EDITORS}# variant 3\n");
    let mut actions = forked(&editors);
    for name in NODES {
        actions.extend([
            judged(name),
            reads(name, OWNER, "draft"),
            reads_nothing(name, EDITOR),
            reads(name, VIEWER, "draft"),
        ]);
    }
    actions.push(holds_blocks("db0", "met", Some(2)));
    actions.extend([
        holds_blocks("db1", "met", None),
        holds_blocks("db2", "met", None),
    ]);
    actions.extend([
        UpdateDoc {
            collection: "Notes".into(),
            doc_id: Text::reference("n"),
            doc_map: json!({ "text": "by the owner" }),
            common: Common {
                retry: true,
                ..as_on("db1", OWNER)
            },
            ..Default::default()
        }
        .into(),
        FinalizeDocument {
            collection: "Notes".into(),
            doc_id: Text::reference("n"),
            expected_data: m::object(json!({ "CID": m::cid() })),
            common: as_on("db2", OWNER),
            ..Default::default()
        }
        .into(),
    ]);
    for name in NODES {
        actions.extend([judged(name), reads(name, OWNER, "by the owner")]);
    }
    actions.extend(shown_on_db0());
    actions.extend(shows_what_db0_shows("db1"));
    actions.extend(shows_what_db0_shows("db2"));
    actions.push(holds_blocks("db0", "written", Some(4)));
    actions.extend([
        holds_blocks("db1", "written", None),
        holds_blocks("db2", "written", None),
    ]);
    TestCase {
        id: integration_test::scenario_id!(),
        without_db: true,
        client_types: Some(&[ClientType::InProcess]),
        ..TestCase::from_actions(actions)
    }
    .execute();
}
