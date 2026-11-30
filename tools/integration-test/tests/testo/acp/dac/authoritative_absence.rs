use integration_test::actions::{
    Actions, AddCollection, AddDACPolicy, AddDoc, AddReplicator, Close, NewNode,
    ObserveDocumentAccess, Start, WaitForPeersEvents, WaitForSync,
};
use integration_test::m;
use integration_test::scenario::{captures, identity::NODE_IDENTITY_BASE, Common, Text};
use integration_test::test_case::TestCase;
use integration_test::ClientType;
use serde_json::{json, Value};
use testo::action::ActionInstance;

const POLICY: &str = r#"
name: Rows
resources:
- name: rows
  relations:
  - name: reader
    types: [actor]
  permissions:
  - name: read
    expr: reader
  - name: update
  - name: delete
"#;

fn on(node: &str) -> Common {
    Common {
        node: Some(node.into()),
        ..Default::default()
    }
}

fn as_actor(node: &str, seed: u64) -> Common {
    Common {
        identity_seed: Some(seed),
        ..on(node)
    }
}

fn policy(node: &str, capture: &str) -> ActionInstance<Actions> {
    AddDACPolicy {
        policy: POLICY.into(),
        expected_data: json!({ "policyID": m::nonempty_string() }),
        common: Common {
            capture: captures([(capture, "/policyID")]),
            ..as_actor(node, 2)
        },
        ..Default::default()
    }
    .into()
}

fn collection(node: &str, capture: &str) -> ActionInstance<Actions> {
    AddCollection {
        sdl: Text::concat([
            Text::from("type Users @policy(id: \""),
            Text::reference(capture),
            Text::from("\", resource: \"rows\") { name: String }"),
        ]),
        common: as_actor(node, 2),
        ..Default::default()
    }
    .into()
}

fn add(node: &str, name: &str, seed: u64, capture: &str) -> ActionInstance<Actions> {
    AddDoc {
        collection: "Users".into(),
        doc_map: Some(json!({ "name": name })),
        common: Common {
            capture: captures([(capture, "/docID")]),
            ..as_actor(node, seed)
        },
        ..Default::default()
    }
    .into()
}

fn observe(node: &str, actor: u64, expected: Value) -> ObserveDocumentAccess {
    ObserveDocumentAccess {
        collection: "Users".into(),
        doc_ids: vec![Text::reference("doc")],
        actor_seed: actor,
        expected_data: expected,
        common: on(node),
        ..Default::default()
    }
}

#[test]
#[mantra_macros::req_test("defra.acp.authoritative_absence")]
fn local_write_authority_discloses_absence_only_to_entitled_actors() {
    let writer = NODE_IDENTITY_BASE + 2;
    let absent: Text = document::DocID::new_v0_from_seed("never written")
        .to_string()
        .into();
    let ids = vec![
        Text::reference("doc"),
        Text::reference("unregistered"),
        absent,
    ];
    TestCase {
        id: integration_test::scenario_id!(),
        client_types: Some(&[ClientType::InProcess]),
        actions: vec![
            NewNode {
                database_dir: Some("".into()),
                ..Default::default()
            }
            .into(),
            policy("db", "policy"),
            collection("db", "policy"),
            add("db", "present", 3, "doc"),
            AddDoc {
                collection: "Users".into(),
                doc_map: Some(json!({ "name": "unregistered" })),
                common: Common {
                    capture: captures([("unregistered", "/docID")]),
                    ..on("db")
                },
                ..Default::default()
            }
            .into(),
            Close {
                keep_data: true,
                ..Default::default()
            }
            .into(),
            Start {
                enable_nac: true,
                node_identity_seed: Some(2),
                enable_signing: Some(true),
                common: as_actor("db", writer),
                ..Default::default()
            }
            .into(),
            ObserveDocumentAccess {
                local_authority: true,
                doc_ids: ids.clone(),
                ..observe("db", 3, json!(["Unknown", "Unknown", "Unknown"]))
            }
            .into(),
            ObserveDocumentAccess {
                local_authority: true,
                doc_ids: ids.clone(),
                ..observe("db", writer, json!(["Denied", "Denied", "NotFound"]))
            }
            .into(),
            ObserveDocumentAccess {
                doc_ids: ids,
                ..observe("db", writer, json!(["Denied", "Denied", "Unknown"]))
            }
            .into(),
        ],
        ..Default::default()
    }
    .execute();
}

#[test]
#[mantra_macros::req_test("defra.acp.authoritative_absence")]
fn peer_document_is_unknown_until_replication_makes_it_visible() {
    let mut actions: Vec<ActionInstance<Actions>> = Vec::new();
    for node in ["source", "replica"] {
        actions.push(
            NewNode {
                network: true,
                enable_signing: node == "replica",
                common: on(node),
                ..Default::default()
            }
            .into(),
        );
        actions.push(
            AddCollection {
                sdl: "type Users { name: String }".into(),
                common: on(node),
                ..Default::default()
            }
            .into(),
        );
        actions.push(
            WaitForPeersEvents {
                start: true,
                common: on(node),
                ..Default::default()
            }
            .into(),
        );
    }
    actions.extend([
        add("source", "peer write", 2, "doc"),
        WaitForSync {
            doc_id: Some(Text::reference("doc")),
            common: Common {
                capture: captures([("head", "/cid")]),
                ..on("source")
            },
            ..Default::default()
        }
        .into(),
        ObserveDocumentAccess {
            delegated_read: true,
            ..observe("replica", 2, json!(["Unknown"]))
        }
        .into(),
        AddReplicator {
            target: "replica".into(),
            collections: vec!["Users".into()],
            common: on("source"),
            ..Default::default()
        }
        .into(),
        WaitForSync {
            doc_id: Some(Text::reference("doc")),
            cid: Some(Text::reference("head")),
            common: on("replica"),
            ..Default::default()
        }
        .into(),
        ObserveDocumentAccess {
            delegated_read: true,
            ..observe("replica", 2, json!(["Visible"]))
        }
        .into(),
    ]);
    TestCase {
        id: integration_test::scenario_id!(),
        client_types: Some(&[ClientType::InProcess]),
        without_db: true,
        actions,
        ..Default::default()
    }
    .execute();
}
