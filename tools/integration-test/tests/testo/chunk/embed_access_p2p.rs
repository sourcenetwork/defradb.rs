//! The vectors of a private article arrive at a peer and stay private there
//! (`defra.chunk.embed.deferred.access_peer`).

use integration_test::actions::{
    embedding_of, Actions, AddCollection, AddDACActorRelationship, AddDACPolicy, AddDoc,
    GenesisReadAccessSpec, NewNode, Request, SyncDocs, WaitForPeersEvents, EMBEDDING_CAPTURE,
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

fn node_with_articles(node: &str, public: bool) -> Vec<Actions> {
    let policy = format!("policy_{node}");
    let mut actions: Vec<Actions> = vec![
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
    ];
    if public {
        actions.push(
            AddCollection {
                sdl: public_schema(),
                common: on(Some(node)),
                ..Default::default()
            }
            .into(),
        );
    }
    actions.push(
        WaitForPeersEvents {
            start: true,
            common: on(Some(node)),
            ..Default::default()
        }
        .into(),
    );
    actions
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
        actions.extend(node_with_articles(node, false));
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
        chunk_ids_request(),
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
        // db0 signs the vectors it computes, so db1 must let its identity update the article.
        AddDACActorRelationship {
            collection: "Article".into(),
            doc_id: Text::reference("article"),
            relation: "writer".into(),
            target_identity_node: Some("db0".into()),
            expected_data: json!({ "existedAlready": false }),
            common: acting("db1", Some(ALICE)),
            ..Default::default()
        }
        .into(),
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

const PUBLIC_CHUNKS: &str = "Public__body_chunk";

/// `Public`: shaped like `Article` with no policy, so a peer takes its vector
/// update from any signer.
fn public_schema() -> Text {
    Text::concat([
        Text::from(
            r#"type Public {
                title: String
                body: String @chunk(maxChars: 64)
                body_v: [Float32!] @embedding(fields: ["body"], "#,
        ),
        Text::reference(EMBEDDING_CAPTURE),
        Text::from(") @index(vector: {dimensions: 3})\n}"),
    ])
}

/// Every chunk of `collection` on `node` holds the model's vector of its text.
fn chunks_have_model_vectors(collection: &str, chunks: &[String], node: &str) -> Actions {
    let rows: Vec<Value> = chunks
        .iter()
        .map(|text| json!({ "text": text, "body_v": embedding_of(&embedding_input(text)) }))
        .collect();
    let mut expected = serde_json::Map::new();
    expected.insert(collection.to_string(), Value::Array(rows));
    let mut common = acting(node, Some(ALICE));
    common.unordered = vec![format!("/data/{collection}")];
    Request {
        request: format!("query {{ {collection} {{ text body_v }} }}").into(),
        expected_data: Value::Object(expected),
        common,
        ..Default::default()
    }
    .into()
}

fn private_chunk_ids() -> Vec<Text> {
    vec![Text::reference("chunk0"), Text::reference("chunk1")]
}

/// Names the private article's chunks `chunk0` and `chunk1` on `db0`.
fn chunk_ids_request() -> Actions {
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
    .into()
}

/// The private article's chunks on `db1`, each with its text and no vector.
fn private_chunks_without_vectors(node: &str) -> Actions {
    let expected: Vec<Value> = chunks_of(PARAGRAPHS, "rivers")
        .iter()
        .map(|text| json!({ "text": text, "body_v": null }))
        .collect();
    let mut common = acting(node, Some(ALICE));
    common.unordered = vec![format!("/data/{CHUNKS}")];
    eventually(
        Request {
            request: format!("query {{ {CHUNKS} {{ text body_v }} }}").into(),
            expected_data: json!({ CHUNKS: expected }),
            common,
            ..Default::default()
        }
        .into(),
    )
}

/// The nearest chunks on `db1` with no vector of their own: their similarity is null.
fn nearest_null(rows: usize, identity: Option<u64>) -> Actions {
    let expected = vec![json!({ "sim": null }); rows];
    let mut common = acting("db1", identity);
    common.unordered = vec![format!("/data/{CHUNKS}")];
    Request {
        request: format!(
            "query {{ {CHUNKS}(order: {{_alias: {{sim: DESC}}}}, limit: {PARAGRAPHS}) {{
                sim: SIMILARITY(body_v: {{vector: [1, 0, 0]}})
            }} }}"
        )
        .into(),
        expected_data: json!({ CHUNKS: expected }),
        common,
        ..Default::default()
    }
    .into()
}

/// `db0`'s private article on both nodes, its chunks on `db1` without vectors,
/// then the vectors `db0` computed and signed, sent to `db1` again, with no
/// grant for `db0` to update the article on `db1`.
fn private_article_vectors_sent(public: bool) -> Vec<Actions> {
    let mut actions = vec![model_embedded(&[])];
    for node in ["db0", "db1"] {
        actions.extend(node_with_articles(node, public));
    }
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
        chunk_ids_request(),
        sync("Article", vec![Text::reference("article")]),
        sync(CHUNKS, private_chunk_ids()),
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
        sync(CHUNKS, private_chunk_ids()),
        private_chunks_without_vectors("db1"),
    ]);
    actions
}

/// A public article on `db0`, embedded there, synced with its chunks to `db1`.
fn public_article_synced(chunks: &[String], topic: &str) -> Vec<Actions> {
    vec![
        AddDoc {
            collection: "Public".into(),
            doc_map: Some(json!({ "title": topic, "body": body(PARAGRAPHS, topic) })),
            common: Common {
                capture: captures([("public", "/docID")]),
                ..acting("db0", Some(ALICE))
            },
            ..Default::default()
        }
        .into(),
        eventually(chunks_have_model_vectors(PUBLIC_CHUNKS, chunks, "db0")),
        Request {
            request: format!("query {{ {PUBLIC_CHUNKS} {{ _docID }} }}").into(),
            common: Common {
                capture: captures([
                    ("public0", &format!("/data/{PUBLIC_CHUNKS}/0/_docID")),
                    ("public1", &format!("/data/{PUBLIC_CHUNKS}/1/_docID")),
                ]),
                ..acting("db0", Some(ALICE))
            },
            ..Default::default()
        }
        .into(),
        sync("Public", vec![Text::reference("public")]),
        sync(
            PUBLIC_CHUNKS,
            vec![Text::reference("public0"), Text::reference("public1")],
        ),
        eventually(chunks_have_model_vectors(PUBLIC_CHUNKS, chunks, "db1")),
    ]
}

fn run(actions: Vec<Actions>) {
    let mut case = without_default_node(actions);
    // Over HTTP the node signs the article instead of Alice, who is then a stranger on db1.
    case.client_types = Some(&[ClientType::InProcess]);
    case.execute();
}

#[test]
#[mantra_macros::req_test("defra.chunk.embed.deferred.access_peer")]
fn without_the_update_permission_a_peer_stores_the_chunks_without_vectors() {
    let private = chunks_of(PARAGRAPHS, "rivers");
    let public = chunks_of(PARAGRAPHS, "lakes");
    let mut inputs: Vec<String> = private.iter().map(|chunk| embedding_input(chunk)).collect();
    inputs.extend(public.iter().map(|chunk| embedding_input(chunk)));
    let mut actions = private_article_vectors_sent(true);
    // No grant: db1 refuses the signed vector update, then takes a public article's.
    actions.extend(public_article_synced(&public, "lakes"));
    actions.extend([
        // The private chunks never gained a vector on db1.
        private_chunks_without_vectors("db1"),
        // A vector search finds none of them: their similarity stays null.
        nearest_null(PARAGRAPHS, Some(ALICE)),
        vector_commits(Some(ALICE), json!([])),
        model_embedded(&inputs),
    ]);
    run(actions);
}

#[test]
#[mantra_macros::req_test("defra.chunk.embed.deferred.access_peer")]
fn a_grant_after_the_refusal_lets_a_new_sync_bring_the_vectors() {
    let inputs: Vec<String> = chunks_of(PARAGRAPHS, "rivers")
        .iter()
        .map(|chunk| embedding_input(chunk))
        .collect();
    let mut actions = private_article_vectors_sent(false);
    actions.extend([
        AddDACActorRelationship {
            collection: "Article".into(),
            doc_id: Text::reference("article"),
            relation: "writer".into(),
            target_identity_node: Some("db0".into()),
            expected_data: json!({ "existedAlready": false }),
            common: acting("db1", Some(ALICE)),
            ..Default::default()
        }
        .into(),
        sync(CHUNKS, private_chunk_ids()),
        eventually(nearest(PARAGRAPHS, Some(ALICE))),
        vector_commits(Some(ALICE), json!([{ "fieldName": "body_v" }])),
        embedding_status(json!({ "pending": 0, "failing": 0 }), Some("db1")),
        model_embedded(&inputs),
    ]);
    run(actions);
}
