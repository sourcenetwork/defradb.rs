//! A writer revoked and granted again, learnt by three nodes in different
//! orders. The owner, on db0, makes the writer a writer of the note. Cut
//! off from both other nodes, db1 takes the writer's update. The owner
//! revokes the writer, which reaches db2, and then, cut off from db2 too,
//! grants the writer again, having seen the revocation. db1 and db2 meet:
//! both hold the revocation and not the second grant, so both judge the
//! write void. Then db0 meets them: it judges the write on arrival, with the
//! second grant held, and counts it; db1 and db2 learn the second grant
//! after judging the write, and must judge it again. Every node then reads
//! the writer's text and holds the same log.

use integration_test::actions::{
    Actions, AddCollection, AddDACActorRelationship, AddDACPolicy, AddDoc, AddReplicator,
    AwaitJudgements, ConnectPeers, DeleteDACActorRelationship, DeleteReplicator, DisconnectPeers,
    GetRelationshipOperations, NewNode, Request, UpdateDoc, WaitForPeersEvents,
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

const OWNER: u64 = 1;
const WRITER: u64 = 2;
const NODES: [&str; 3] = ["db0", "db1", "db2"];

pub(super) fn on(node: &str) -> Common {
    Common {
        node: Some(node.into()),
        ..Default::default()
    }
}

pub(super) fn as_on(node: &str, seed: u64) -> Common {
    Common {
        identity_seed: Some(seed),
        ..on(node)
    }
}

pub(super) fn eventually(common: Common) -> Common {
    Common {
        eventually: Some(Eventually {
            timeout_millis: Some(30_000),
            interval_millis: Some(100),
        }),
        ..common
    }
}

pub(super) fn node(name: &str, seed: u64) -> Actions {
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
    notes_under(POLICY, node)
}

/// [`notes_on`] under `policy`.
pub(super) fn notes_under(policy: &str, node: &str) -> Vec<Actions> {
    vec![
        AddDACPolicy {
            policy: policy.into(),
            expected_data: if node == "db0" {
                json!({ "policyID": m::nonempty_string() })
            } else {
                json!({ "policyID": m::r("policy") })
            },
            common: Common {
                capture: if node == "db0" {
                    captures([("policy", "/policyID")])
                } else {
                    Default::default()
                },
                ..as_on(node, OWNER)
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
            common: as_on(node, OWNER),
            ..Default::default()
        }
        .into(),
    ]
}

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

pub(super) fn connect(from: &str, to: &str) -> Actions {
    ConnectPeers {
        target: to.into(),
        common: on(from),
        ..Default::default()
    }
    .into()
}

pub(super) fn disconnect(from: &str, to: &str) -> Actions {
    DisconnectPeers {
        targets: vec![to.into()],
        common: on(from),
        ..Default::default()
    }
    .into()
}

pub(super) fn replicate(from: &str, to: &str) -> Actions {
    AddReplicator {
        target: to.into(),
        common: on(from),
        ..Default::default()
    }
    .into()
}

pub(super) fn unreplicate(from: &str, to: &str) -> Actions {
    DeleteReplicator {
        target: to.into(),
        common: on(from),
        ..Default::default()
    }
    .into()
}

/// `a` and `b` meet: connected and replicating both ways.
pub(super) fn meet(a: &str, b: &str) -> Vec<Actions> {
    vec![connect(a, b), replicate(a, b), replicate(b, a)]
}

/// Each pair, `(from, to)`, meets no more: no replication either way, and
/// `from`, which opened the connection, closes it, for a while.
pub(super) fn cut(pairs: &[(&str, &str)]) -> Vec<Actions> {
    let mut actions = Vec::new();
    for (from, to) in pairs {
        actions.extend([
            unreplicate(from, to),
            unreplicate(to, from),
            disconnect(from, to),
        ]);
    }
    for (from, to) in pairs {
        actions.extend([
            WaitForPeersEvents {
                disconnected: Some(vec![(*to).to_owned()]),
                common: on(from),
                ..Default::default()
            }
            .into(),
            WaitForPeersEvents {
                stays_disconnected: Some(vec![(*to).to_owned()]),
                millis: Some(500),
                common: on(from),
                ..Default::default()
            }
            .into(),
        ]);
    }
    actions
}

pub(super) fn reads(node: &str, text: &str) -> Actions {
    Request {
        request: "query { Notes { text } }".into(),
        expected_data: json!({ "Notes": [{ "text": text }] }),
        common: eventually(as_on(node, OWNER)),
        ..Default::default()
    }
    .into()
}

pub(super) fn holds_operations(node: &str, count: u64) -> Actions {
    GetRelationshipOperations {
        policy_id: Text::reference("policy"),
        expected_data: json!({ "operations": m::length(count) }),
        common: eventually(as_on(node, OWNER)),
        ..Default::default()
    }
    .into()
}

pub(super) fn judged(node: &str) -> Actions {
    AwaitJudgements {
        common: on(node),
        ..Default::default()
    }
    .into()
}

#[test]
#[mantra_macros::req_test("defra.acp.documents.judged_again")]
#[mantra_macros::req_test("defra.acp.documents.order")]
fn nodes_that_learn_a_regrant_in_different_orders_converge() {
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
        grant("reader", None, Some("db1")),
        grant("reader", None, Some("db2")),
        // The owner's own node is sent the note only while it holds share.
        grant("reader", None, Some("db0")),
        grant("writer", Some(WRITER), None),
    ]);
    actions.extend(meet("db0", "db1"));
    actions.extend(meet("db0", "db2"));
    actions.extend(meet("db2", "db1"));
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
        holds_operations("db1", 5),
        holds_operations("db2", 5),
        reads("db1", "draft"),
        reads("db2", "draft"),
    ]);

    // db1, alone, takes the writer's update, pinning the first grant.
    actions.extend(cut(&[("db0", "db1"), ("db2", "db1")]));
    actions.push(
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
    );
    actions.push(reads("db1", "by the writer"));

    // The owner revokes the writer; db2 learns it.
    actions.extend([
        DeleteDACActorRelationship {
            collection: "Notes".into(),
            doc_id: Text::reference("n"),
            relation: "writer".into(),
            target_identity_seed: Some(WRITER),
            expected_data: json!({ "recordFound": true }),
            common: as_on("db0", OWNER),
            ..Default::default()
        }
        .into(),
        holds_operations("db2", 6),
    ]);

    // Cut off from db2 as well, the owner grants the writer again.
    actions.extend(cut(&[("db0", "db2")]));
    actions.extend([
        grant("writer", Some(WRITER), None),
        holds_operations("db0", 7),
    ]);

    // db1 and db2 meet: each holds the revocation and not the second grant,
    // and judges the write void.
    actions.extend(meet("db2", "db1"));
    actions.extend([
        holds_operations("db1", 6),
        judged("db1"),
        judged("db2"),
        reads("db2", "draft"),
        reads("db1", "draft"),
    ]);

    // db0 meets both: it judges the write with the second grant held, and
    // db1 and db2 learn the second grant after judging the write.
    actions.extend(meet("db0", "db1"));
    actions.extend(meet("db0", "db2"));
    for name in NODES {
        actions.extend([holds_operations(name, 7), judged(name)]);
    }
    for name in NODES {
        actions.push(reads(name, "by the writer"));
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
    for name in ["db1", "db2"] {
        actions.push(
            GetRelationshipOperations {
                policy_id: Text::reference("policy"),
                expected_data: json!({ "operations": m::r("operations") }),
                common: eventually(as_on(name, OWNER)),
                ..Default::default()
            }
            .into(),
        );
    }
    TestCase {
        id: integration_test::scenario_id!(),
        without_db: true,
        client_types: Some(&[ClientType::InProcess]),
        ..TestCase::from_actions(actions)
    }
    .execute();
}
