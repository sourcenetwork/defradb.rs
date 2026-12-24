//! Under a policy no chunk is deleted, so a chunk a revoked writer's text
//! replaced is shown again once the text uses it again, on the writing node
//! and on a peer (`defra.chunk.replicate.protected_kept`).

use integration_test::actions::{
    Actions, AddCollection, AddDACActorRelationship, AddDACPolicy, AddDoc, AddReplicator,
    AwaitJudgements, ConnectPeers, DeleteDACActorRelationship, NewNode, Request, UpdateDoc,
    WaitForPeersEvents,
};
use integration_test::m;
use integration_test::scenario::{captures, Common, Eventually, Text};
use integration_test::test_case::TestCase;
use integration_test::ClientType;
use serde_json::{json, Value};

use super::support::{texts, CHUNKS};

const POLICY: &str = r#"
name: articles
resources:
- name: article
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
const WRITER: u64 = 3;
const NODES: [&str; 2] = ["db0", "db1"];
const FIRST: &str = "The first paragraph of the story.";
const SECOND: &str = "The second paragraph of the story.";
const REPLACED: &str = "A second paragraph the writer wrote instead.";

fn as_on(node: &str, seed: Option<u64>) -> Common {
    Common {
        node: Some(node.into()),
        identity_seed: seed,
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

fn two(first: &str, second: &str) -> String {
    format!("{first}\n\n{second}")
}

/// The owner reads `body` on `node`, and exactly its chunks.
fn shows(node: &str, body: &str) -> Vec<Actions> {
    let rows: Vec<Value> = texts(body)
        .into_iter()
        .map(|text| json!({ "text": text }))
        .collect();
    let mut chunks = eventually(as_on(node, Some(OWNER)));
    chunks.unordered = vec![format!("/data/{CHUNKS}")];
    vec![
        Request {
            request: "query { Article { body } }".into(),
            expected_data: json!({ "Article": [{ "body": body }] }),
            common: eventually(as_on(node, Some(OWNER))),
            ..Default::default()
        }
        .into(),
        Request {
            request: format!("query {{ {CHUNKS} {{ text }} }}").into(),
            expected_data: json!({ CHUNKS: rows }),
            common: chunks,
            ..Default::default()
        }
        .into(),
    ]
}

fn writer(add: bool) -> Actions {
    let common = as_on("db0", Some(OWNER));
    if add {
        AddDACActorRelationship {
            collection: "Article".into(),
            doc_id: Text::reference("article"),
            relation: "writer".into(),
            target_identity_seed: Some(WRITER),
            expected_data: json!({ "existedAlready": false }),
            common,
            ..Default::default()
        }
        .into()
    } else {
        DeleteDACActorRelationship {
            collection: "Article".into(),
            doc_id: Text::reference("article"),
            relation: "writer".into(),
            target_identity_seed: Some(WRITER),
            expected_data: json!({ "recordFound": true }),
            common,
            ..Default::default()
        }
        .into()
    }
}

/// The owner's article on db0 and db1, which replicate to each other; the
/// writer replaces its second paragraph on db1, and the owner revokes the
/// writer on db0. Both nodes read the original body and both its chunks.
#[test]
#[mantra_macros::req_test("defra.chunk.replicate.protected_kept")]
fn a_chunk_a_revoked_writer_replaced_is_shown_again_on_the_writing_node_and_a_peer() {
    let mut actions = Vec::new();
    for (seed, node) in NODES.iter().enumerate() {
        actions.push(
            NewNode {
                node_identity_seed: Some(10 + seed as u64),
                network: true,
                with_identity: true,
                enable_signing: true,
                common: as_on(node, None),
                ..Default::default()
            }
            .into(),
        );
    }
    for node in NODES {
        actions.extend([
            AddDACPolicy {
                policy: POLICY.into(),
                expected_data: json!({
                    "policyID": if node == "db0" { m::nonempty_string() } else { m::r("policy") }
                }),
                common: Common {
                    capture: if node == "db0" {
                        captures([("policy", "/policyID")])
                    } else {
                        Default::default()
                    },
                    ..as_on(node, Some(OWNER))
                },
                ..Default::default()
            }
            .into(),
            AddCollection {
                sdl: Text::concat([
                    Text::from(r#"type Article @policy(id: ""#),
                    Text::reference("policy"),
                    Text::from(r#"", resource: "article") { body: String @chunk(maxChars: 64) }"#),
                ]),
                common: as_on(node, Some(OWNER)),
                ..Default::default()
            }
            .into(),
        ]);
    }
    actions.extend([
        AddDoc {
            collection: "Article".into(),
            doc_map: Some(json!({ "body": two(FIRST, SECOND) })),
            common: Common {
                capture: captures([("article", "/docID")]),
                retry: true,
                ..as_on("db0", Some(OWNER))
            },
            ..Default::default()
        }
        .into(),
        AddDACActorRelationship {
            collection: "Article".into(),
            doc_id: Text::reference("article"),
            relation: "reader".into(),
            target_identity_node: Some("db1".into()),
            expected_data: json!({ "existedAlready": false }),
            common: as_on("db0", Some(OWNER)),
            ..Default::default()
        }
        .into(),
        // The owner's own node is sent the writer's chunks only while it
        // holds share.
        AddDACActorRelationship {
            collection: "Article".into(),
            doc_id: Text::reference("article"),
            relation: "reader".into(),
            target_identity_node: Some("db0".into()),
            expected_data: json!({ "existedAlready": false }),
            common: as_on("db0", Some(OWNER)),
            ..Default::default()
        }
        .into(),
        writer(true),
        ConnectPeers {
            target: "db1".into(),
            common: as_on("db0", None),
            ..Default::default()
        }
        .into(),
    ]);
    for (from, to) in [("db0", "db1"), ("db1", "db0")] {
        actions.push(
            AddReplicator {
                target: to.into(),
                common: as_on(from, None),
                ..Default::default()
            }
            .into(),
        );
    }
    for node in NODES {
        actions.push(
            WaitForPeersEvents {
                start: true,
                common: as_on(node, None),
                ..Default::default()
            }
            .into(),
        );
    }
    actions.extend(shows("db1", &two(FIRST, SECOND)));
    actions.push(
        UpdateDoc {
            collection: "Article".into(),
            doc_id: Text::reference("article"),
            doc_map: json!({ "body": two(FIRST, REPLACED) }),
            common: Common {
                retry: true,
                ..as_on("db1", Some(WRITER))
            },
            ..Default::default()
        }
        .into(),
    );
    for node in NODES {
        actions.extend(shows(node, &two(FIRST, REPLACED)));
    }
    actions.push(writer(false));
    for node in NODES {
        actions.push(
            AwaitJudgements {
                common: eventually(as_on(node, None)),
                ..Default::default()
            }
            .into(),
        );
        actions.extend(shows(node, &two(FIRST, SECOND)));
    }
    TestCase {
        id: integration_test::scenario_id!(),
        without_db: true,
        client_types: Some(&[ClientType::InProcess]),
        ..TestCase::from_actions(actions)
    }
    .execute();
}
