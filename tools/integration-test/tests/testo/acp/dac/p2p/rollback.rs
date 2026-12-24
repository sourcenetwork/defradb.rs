//! A revoked writer's void writes leave nothing behind, in any kind of
//! field: a last-writer-wins string, a JSON field, a text field, a counter
//! and a chunked string, with its chunks, all read, on every node, as they
//! did before those writes.

use integration_test::actions::{
    Actions, AddCollection, AddDACActorRelationship, AddDACPolicy, AddDoc, AddReplicator,
    AwaitJudgements, ConnectPeers, DeleteDACActorRelationship, DisconnectPeers,
    GetRelationshipOperations, NewNode, Request, UpdateDoc, WaitForPeersEvents,
};
use integration_test::m;
use integration_test::scenario::{captures, Common, Eventually, Text};
use integration_test::test_case::TestCase;
use integration_test::ClientType;
use serde_json::{json, Value};

/// Notes with writers and readers; the owner does everything.
const POLICY: &str = r#"
name: notes
resources:
- name: note
  relations:
  - name: writer
    types:
    - actor
  - name: reader
    types:
    - actor
  permissions:
  - name: read
    expr: writer + reader
  - name: share
    expr: writer + reader
  - name: decrypt
    expr: writer + reader
  - name: update
    expr: writer
  - name: finalize
  - name: delete
"#;

/// One field of each kind.
const FIELDS: &str = "{ name: String meta: JSON @crdt(type: json) \
                      body: String @crdt(type: text) count: Int @crdt(type: pncounter) long: String @chunk(maxChars: 64) }";

const OWNER: u64 = 1;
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
                Text::from(r#"", resource: "note") "#),
                Text::from(FIELDS),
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

fn write(node: &str, seed: u64, fields: Value) -> Actions {
    UpdateDoc {
        collection: "Notes".into(),
        doc_id: Text::reference("n"),
        doc_map: fields,
        common: Common {
            retry: true,
            ..as_on(node, seed)
        },
        ..Default::default()
    }
    .into()
}

/// The owner on `node` reads the note, waiting until it is `note`.
fn reads(node: &str, note: Value) -> Actions {
    Request {
        request: "query { Notes { name meta body count } }".into(),
        expected_data: json!({ "Notes": [note] }),
        common: Common {
            eventually: eventually(),
            ..as_on(node, OWNER)
        },
        ..Default::default()
    }
    .into()
}

fn chunks(node: &str, text: &str) -> Actions {
    Request {
        request: "query { Notes__long_chunk { text } }".into(),
        expected_data: json!({ "Notes__long_chunk": [{"text": text}] }),
        common: Common {
            eventually: eventually(),
            ..as_on(node, OWNER)
        },
        ..Default::default()
    }
    .into()
}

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

/// `node` holds `count` composite blocks of the note, void ones included.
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

/// The owner revokes the writer on db0 while the writer, cut off, sets the
/// name, adds a key to `meta`, edits the body, increments the counter and
/// replaces the chunked text on db1. Once the nodes meet, both judge those writes void and read the note
/// as the owner created it. The owner's next JSON write then reads the same
/// on both: no void edit is left in the field for it to race.
#[test]
#[mantra_macros::req_test("defra.acp.documents.order")]
fn a_revoked_writers_void_writes_leave_every_field_kind_as_it_was() {
    let created = json!({
        "name": "team",
        "meta": { "topic": "plans" },
        "body": "draft",
        "count": 1,
    });
    let mut doc = created.clone();
    doc["long"] = json!("first");
    let mut actions = vec![node("db0", 10), node("db1", 11)];
    actions.extend(notes_on("db0"));
    actions.extend(notes_on("db1"));
    actions.extend([
        AddDoc {
            collection: "Notes".into(),
            doc_map: Some(doc),
            common: Common {
                capture: captures([("n", "/docID")]),
                retry: true,
                ..as_on("db0", OWNER)
            },
            ..Default::default()
        }
        .into(),
        grant("db0", "writer", Some(WRITER), None),
        grant("db0", "reader", None, Some("db0")),
        grant("db0", "reader", None, Some("db1")),
        connect("db1", "db0"),
        replicate("db0", "db1"),
        replicate("db1", "db0"),
        reads("db1", created.clone()),
        holds_operations("db1", 4),
        DisconnectPeers {
            targets: vec!["db0".into()],
            common: on("db1"),
            ..Default::default()
        }
        .into(),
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
        write(
            "db1",
            WRITER,
            json!({
                "name": "renamed",
                "meta": { "topic": "plans", "hidden": true },
                "body": "draft, edited",
                "count": 5,
                "long": "second",
            }),
        ),
        reads(
            "db1",
            json!({
                "name": "renamed",
                "meta": { "topic": "plans", "hidden": true },
                "body": "draft, edited",
                "count": 6,
            }),
        ),
        chunks("db1", "second"),
        connect("db1", "db0"),
        holds_operations("db0", 5),
        holds_operations("db1", 5),
        holds_blocks("db0", 2),
        judged("db0"),
        judged("db1"),
        reads("db0", created.clone()),
        reads("db1", created),
        chunks("db0", "first"),
        chunks("db1", "first"),
        write("db0", OWNER, json!({ "meta": { "topic": "dates" } })),
        reads(
            "db0",
            json!({
                "name": "team",
                "meta": { "topic": "dates" },
                "body": "draft",
                "count": 1,
            }),
        ),
        reads(
            "db1",
            json!({
                "name": "team",
                "meta": { "topic": "dates" },
                "body": "draft",
                "count": 1,
            }),
        ),
    ]);
    TestCase {
        id: integration_test::scenario_id!(),
        without_db: true,
        client_types: Some(&[ClientType::InProcess, ClientType::RustHttp]),
        ..TestCase::from_actions(actions)
    }
    .execute();
}
