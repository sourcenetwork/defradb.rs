//! The vectors of a private article arrive at a peer and stay private there
//! (`defra.chunk.embed.deferred.access_peer`).

use integration_test::actions::{
    Actions, AddCollection, AddDACActorRelationship, AddDACPolicy, AddDoc, GenesisReadAccessSpec,
    NewNode, Request, SyncDocs, WaitForPeersEvents,
};
use integration_test::m;
use integration_test::scenario::{captures, Common, Text};
use integration_test::{ClientType, USER_ACP_POLICY};
use serde_json::{json, Value};

use super::access_support::{ALICE, BOB};
use super::embed_support::{
    chunks_of, embedded_schema, embedding_input, embedding_status, model_embedded, model_holds,
    model_is_asked, vectors_written,
};
use super::replicate_concurrent::connect;
use super::support::{body, eventually, on, without_default_node, CHUNKS};

const PARAGRAPHS: usize = 2;

fn acting(node: &str, identity: Option<u64>) -> Common {
    Common {
        identity_seed: identity,
        ..on(Some(node))
    }
}

fn node_with_articles(node: &str) -> Vec<Actions> {
    let policy = format!("policy_{node}");
    vec![
        NewNode {
            network: true,
            with_identity: true,
            enable_signing: true,
            // Opt in so the peer registers Alice as owner; addressed grants no reader.
            genesis_read_access: Some(Box::new(GenesisReadAccessSpec {
                collection: "Article".into(),
                addressed_by: Some("addressee".into()),
            })),
            common: on(Some(node)),
            ..Default::default()
        }
        .into(),
        AddDACPolicy {
            policy: USER_ACP_POLICY.into(),
            expected_data: json!({ "policyID": m::nonempty_string() }),
            common: Common {
                capture: captures([(policy.as_str(), "/policyID")]),
                ..acting(node, Some(ALICE))
            },
            ..Default::default()
        }
        .into(),
        AddCollection {
            sdl: embedded_schema(Some(&policy)),
            common: on(Some(node)),
            ..Default::default()
        }
        .into(),
        WaitForPeersEvents {
            start: true,
            common: on(Some(node)),
            ..Default::default()
        }
        .into(),
    ]
}

fn sync(collection: &str, ids: Vec<Text>) -> Actions {
    SyncDocs {
        collection: collection.into(),
        doc_ids: ids,
        concurrency: 1,
        common: on(Some("db1")),
        ..Default::default()
    }
    .into()
}

/// The nearest chunks on `db1`, as `identity`.
fn nearest(rows: usize, identity: Option<u64>) -> Actions {
    let expected = vec![json!({ "sim": 1.0 }); rows];
    Request {
        request: format!(
            "query {{ {CHUNKS}(order: {{_alias: {{sim: DESC}}}}, limit: {PARAGRAPHS}) {{
                sim: SIMILARITY(body_v: {{vector: [1, 0, 0]}})
            }} }}"
        )
        .into(),
        expected_data: json!({ CHUNKS: expected }),
        common: acting("db1", identity),
        ..Default::default()
    }
    .into()
}

fn vector_commits(identity: Option<u64>, expected: Value) -> Actions {
    Request {
        request: Text::concat([
            Text::from(r#"query { _commits(docID: ""#),
            Text::reference("chunk0"),
            Text::from(r#"", filter: {fieldName: {_eq: "body_v"}}) { fieldName } }"#),
        ]),
        expected_data: json!({ "_commits": expected }),
        common: acting("db1", identity),
        ..Default::default()
    }
    .into()
}

#[test]
#[mantra_macros::req_test("defra.chunk.embed.deferred.access_peer")]
fn a_private_articles_vectors_stay_private_on_a_peer() {
    let inputs: Vec<String> = chunks_of(PARAGRAPHS, "rivers")
        .iter()
        .map(|chunk| embedding_input(chunk))
        .collect();
    let mut actions = vec![model_embedded(&[])];
    for node in ["db0", "db1"] {
        actions.extend(node_with_articles(node));
    }
    let chunk_ids = || vec![Text::reference("chunk0"), Text::reference("chunk1")];
    actions.extend([
        connect(),
        model_holds(true),
        AddDoc {
            collection: "Article".into(),
            doc_map: Some(json!({ "title": "secret", "body": body(PARAGRAPHS, "rivers") })),
            common: Common {
                retry: true,
                capture: captures([("article", "/docID")]),
                ..acting("db0", Some(ALICE))
            },
            ..Default::default()
        }
        .into(),
        model_is_asked(),
        AddDACActorRelationship {
            collection: "Article".into(),
            doc_id: Text::reference("article"),
            relation: "reader".into(),
            target_identity_node: Some("db1".into()),
            expected_data: json!({ "existedAlready": false }),
            common: acting("db0", Some(ALICE)),
            ..Default::default()
        }
        .into(),
        Request {
            request: format!("query {{ {CHUNKS}(order: {{hash: ASC}}) {{ _docID }} }}").into(),
            common: Common {
                capture: captures([
                    ("chunk0", &format!("/data/{CHUNKS}/0/_docID")),
                    ("chunk1", &format!("/data/{CHUNKS}/1/_docID")),
                ]),
                ..acting("db0", Some(ALICE))
            },
            ..Default::default()
        }
        .into(),
        sync("Article", vec![Text::reference("article")]),
        sync(CHUNKS, chunk_ids()),
        eventually(
            Request {
                request: format!("query {{ {CHUNKS} {{ body_v }} }}").into(),
                expected_data: json!({ CHUNKS: vec![json!({ "body_v": null }); PARAGRAPHS] }),
                common: acting("db1", Some(ALICE)),
                ..Default::default()
            }
            .into(),
        ),
        model_holds(false),
        vectors_written(Some("db0")),
        sync(CHUNKS, chunk_ids()),
        eventually(nearest(PARAGRAPHS, Some(ALICE))),
        vector_commits(Some(ALICE), json!([{ "fieldName": "body_v" }])),
        nearest(0, Some(BOB)),
        vector_commits(Some(BOB), json!([])),
        nearest(0, None),
        vector_commits(None, json!([])),
        embedding_status(json!({ "pending": 0, "failing": 0 }), Some("db1")),
        model_embedded(&inputs),
    ]);
    let mut case = without_default_node(actions);
    // Over HTTP the node signs the article instead of Alice, who is then a stranger on db1.
    case.client_types = Some(&[ClientType::InProcess]);
    case.execute();
}
