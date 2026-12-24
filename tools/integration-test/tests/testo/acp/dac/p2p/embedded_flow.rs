//! The embedded flow on three real `defradb start` processes, node
//! identities only: a developer whose key no node holds signs the policy,
//! the nodes define the same collection naming the developer as its owner,
//! and node 0 writes, grants, revokes and finalizes. Every node here is a
//! process of its own, so these run under the HTTP and CLI clients.

use integration_test::actions::{
    Actions, AddCollection, AddDACActorRelationship, AddDoc, AddReplicator, ConnectPeers,
    DeleteDACActorRelationship, DisconnectPeers, FinalizeDocument, GetCollections,
    GetDACPolicyRevisions, NewNode, PolicyPeers, Request, Restart, SetActiveCollectionVersion,
    SignedDACPolicy, SyncCollectionVersions, UpdateDoc, Wait,
};
use integration_test::m;
use integration_test::nodes::ProcessBinary;
use integration_test::scenario::identity::{did, NODE_IDENTITY_BASE};
use integration_test::scenario::{captures, Common, Eventually, Text};
use integration_test::test_case::TestCase;
use integration_test::ClientType;
use serde_json::{json, Value};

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
  - name: update
    expr: writer
  - name: finalize
  - name: delete
"#;

/// The developer, whose key no node holds.
const DEVELOPER: u64 = 5;

fn on(node: &str) -> Common {
    Common {
        node: Some(node.into()),
        ..Default::default()
    }
}

/// The identity seed node `dbN` starts with.
fn seed_of(node: &str) -> u64 {
    node.trim_start_matches("db")
        .parse::<u64>()
        .expect("a node named dbN")
        + 1
}

/// `node` acting as its own identity.
fn as_node(node: &str) -> Common {
    Common {
        identity_seed: Some(NODE_IDENTITY_BASE + seed_of(node)),
        ..on(node)
    }
}

fn eventually() -> Option<Eventually> {
    Some(Eventually {
        timeout_millis: Some(40_000),
        interval_millis: Some(250),
    })
}

fn node(name: &str) -> Actions {
    NewNode {
        process: Some(ProcessBinary::Rust),
        node_identity_seed: Some(seed_of(name)),
        network: true,
        database_dir: Some(String::new()),
        start_args: vec![Text::from("--document-acp-type"), Text::from("local")],
        common: on(name),
        ..Default::default()
    }
    .into()
}

fn notes_sdl() -> Text {
    Text::concat([
        Text::from(r#"type Notes @policy(id: ""#),
        Text::reference("p"),
        Text::from(format!(
            r#"", resource: "note", owner: "{}") {{ text: String }}"#,
            did(DEVELOPER)
        )),
    ])
}

fn define(node: &str) -> Actions {
    AddCollection {
        sdl: notes_sdl(),
        common: as_node(node),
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
        collections: vec!["Notes".into()],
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
        common: as_node("db0"),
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

/// `node`, as its own identity, reads the notes, waiting until they are
/// `texts`.
fn reads(node: &str, texts: &[&str]) -> Actions {
    let notes: Vec<Value> = texts.iter().map(|text| json!({ "text": text })).collect();
    Request {
        request: "query { Notes { text } }".into(),
        expected_data: json!({ "Notes": notes }),
        common: Common {
            eventually: eventually(),
            ..as_node(node)
        },
        ..Default::default()
    }
    .into()
}

#[test]
#[mantra_macros::req_test("defra.acp.policy_store.signed")]
#[mantra_macros::req_test("defra.acp.exchange.fetch")]
#[mantra_macros::req_test("defra.acp.exchange.converge")]
fn three_nodes_share_a_developers_policy_and_collection() {
    let actions: Vec<Actions> = vec![
        node("db0"),
        node("db1"),
        node("db2"),
        SignedDACPolicy {
            policy: POLICY.into(),
            expected_data: m::object(json!({ "Owner": did(DEVELOPER) })),
            common: Common {
                identity_seed: Some(DEVELOPER),
                capture: captures([("p", "/PolicyID"), ("record", "/Record")]),
                ..on("db0")
            },
            ..Default::default()
        }
        .into(),
        SignedDACPolicy {
            record: Some(Text::reference("record")),
            expected_data: m::object(json!({ "PolicyID": m::r("p") })),
            common: on("db1"),
            ..Default::default()
        }
        .into(),
        define("db0"),
        define("db1"),
        GetCollections {
            collection_name: Some("Notes".into()),
            expected_data: json!({ "collections": [m::object(json!({
                "CollectionID": m::nonempty_string(),
            }))] }),
            common: Common {
                capture: captures([("v", "/collections/0/VersionID")]),
                ..on("db0")
            },
            ..Default::default()
        }
        .into(),
        connect("db1", "db0"),
        connect("db2", "db0"),
        // db2 holds neither: it fetches the policy, then the collection.
        // It may be connected to db1 too by then, so what each peer
        // answered is not pinned; what db2 holds afterwards is.
        PolicyPeers {
            policy_id: Some(Text::reference("p")),
            common: on("db2"),
            ..Default::default()
        }
        .into(),
        GetDACPolicyRevisions {
            policy_id: Text::reference("p"),
            expected_data: json!({ "revisions": [m::object(json!({
                "PolicyID": m::r("p"),
                "Owner": did(DEVELOPER),
                "State": "current",
            }))] }),
            common: on("db2"),
            ..Default::default()
        }
        .into(),
        SyncCollectionVersions {
            version_ids: vec![Text::reference("v")],
            common: on("db2"),
            ..Default::default()
        }
        .into(),
        SetActiveCollectionVersion {
            version_id: Text::reference("v"),
            common: on("db2"),
            ..Default::default()
        }
        .into(),
        replicate("db0", "db1"),
        replicate("db0", "db2"),
        replicate("db1", "db0"),
        AddDoc {
            collection: "Notes".into(),
            doc_map: Some(json!({ "text": "one" })),
            common: Common {
                capture: captures([("n", "/docID")]),
                ..as_node("db0")
            },
            ..Default::default()
        }
        .into(),
        grant("reader", "db1"),
        reads("db1", &["one"]),
        reads("db2", &[]),
        grant("writer", "db1"),
        // The grant reaches db1 with the next exchange, within a tick or two.
        Wait {
            millis: Some(5_000),
            ..Default::default()
        }
        .into(),
        write("db1", "one, by db1"),
        reads("db0", &["one, by db1"]),
        DisconnectPeers {
            targets: vec!["db1".into()],
            common: on("db0"),
            ..Default::default()
        }
        .into(),
        DeleteDACActorRelationship {
            collection: "Notes".into(),
            doc_id: Text::reference("n"),
            relation: "writer".into(),
            target_identity_seed: Some(NODE_IDENTITY_BASE + seed_of("db1")),
            expected_data: json!({ "recordFound": true }),
            common: as_node("db0"),
            ..Default::default()
        }
        .into(),
        write("db1", "one, by db1 while apart"),
        // The disconnect sticks on db0's side until db0 dials again.
        connect("db0", "db1"),
        // The revocation voids db1's unstamped writes on both nodes.
        reads("db0", &["one"]),
        reads("db1", &["one"]),
        FinalizeDocument {
            collection: "Notes".into(),
            doc_id: Text::reference("n"),
            expected_data: json!({ "CID": m::cid() }),
            expected_error: None,
            common: as_node("db0"),
        }
        .into(),
        Restart {
            common: on("db1"),
            ..Default::default()
        }
        .into(),
        connect("db1", "db0"),
        reads("db1", &["one"]),
        reads("db2", &[]),
    ];
    TestCase {
        id: integration_test::scenario_id!(),
        actions: actions.into_iter().map(Into::into).collect(),
        client_types: Some(&[ClientType::RustHttp, ClientType::Cli]),
        ..Default::default()
    }
    .execute();
}
