//! Chunk vectors follow the write (`defra.chunk.embed.deferred`).

use integration_test::actions::{
    Actions, AddCollection, AddDACPolicy, AddDoc, Close, DeleteCollection, DeleteDoc,
    EmbeddingModel, EmbeddingStatus, NewNode, PurgeDocs, Request, Start, Truncate,
};
use integration_test::m;
use integration_test::scenario::{captures, Common, Text};
use integration_test::test_case::TestCase;
use integration_test::USER_ACP_POLICY;
use serde_json::{json, Value};

use super::access_support::{ALICE, BOB};
use super::embed_failure::{model_answers, model_fails, MODEL_FAILED};
use super::embed_support::{
    add_embedded_collection, chunks_have_no_vectors, chunks_have_vectors, chunks_have_vectors_but,
    chunks_of, embedded_schema, embedding_input, embedding_status, embedding_status_becomes,
    model_embedded, model_holds, model_is_asked, paragraph, vectors_written,
};
use super::rank_support::{add_article_about, body_about, ranked, score};
use super::support::{
    add_article, add_article_on, body, eventually, on, update_article, without_default_node, CHUNKS,
};

const PARAGRAPHS: usize = 3;

fn inputs(chunks: &[String]) -> Vec<String> {
    chunks.iter().map(|chunk| embedding_input(chunk)).collect()
}

/// One chunk per topic, as `body_about` is cut.
fn chunks_about(topics: &[&str]) -> Vec<String> {
    topics
        .iter()
        .enumerate()
        .map(|(i, topic)| paragraph(i, topic, i + 1 == topics.len()))
        .collect()
}

fn pending(pending: usize, failing: usize) -> Value {
    json!({ "pending": pending, "failing": failing })
}

/// The chunks nearest to rivers, with their articles' titles, as `identity`.
fn nearest(limit: usize, titles: &[&str], identity: Option<u64>) -> Actions {
    let rows: Vec<Value> = titles
        .iter()
        .map(|title| json!({ "sim": 1.0, "source": { "title": title } }))
        .collect();
    Request {
        request: format!(
            "query {{ {CHUNKS}(order: {{_alias: {{sim: DESC}}}}, limit: {limit}) {{
                sim: SIMILARITY(body_v: {{vector: [1, 0, 0]}})
                source {{ title }}
            }} }}"
        )
        .into(),
        expected_data: json!({ CHUNKS: rows }),
        common: Common {
            identity_seed: identity,
            unordered: vec![format!("/data/{CHUNKS}")],
            ..Default::default()
        },
        ..Default::default()
    }
    .into()
}

#[test]
#[mantra_macros::req_test("defra.chunk.embed.deferred.commit_first")]
fn a_write_commits_before_its_chunk_vectors() {
    let chunks = chunks_of(4, "rivers");
    TestCase::from_actions(vec![
        model_embedded(&[]),
        add_embedded_collection(None),
        model_holds(true),
        add_article(&body(4, "rivers"), "article"),
        model_is_asked(),
        chunks_have_no_vectors(&chunks, None),
        embedding_status(pending(4, 0), None),
        model_holds(false),
        vectors_written(None),
        chunks_have_vectors(&chunks, None),
    ])
    .execute();
}

fn status_of(collection: &str, expected: Value) -> Actions {
    EmbeddingStatus {
        collection: collection.into(),
        expected_data: expected,
        ..Default::default()
    }
    .into()
}

#[test]
#[mantra_macros::req_test("defra.chunk.embed.deferred.status")]
fn the_embedding_status_counts_the_chunks_still_owed() {
    TestCase::from_actions(vec![
        model_embedded(&[]),
        add_embedded_collection(None),
        status_of("Article", pending(0, 0)),
        status_of(CHUNKS, pending(0, 0)),
        model_holds(true),
        add_article(&body(2, "rivers"), "first"),
        add_article(&body(3, "music"), "second"),
        status_of(CHUNKS, pending(5, 0)),
        status_of("Article", pending(0, 0)),
        // A chunk that is gone is owed nothing.
        update_article("second", &body(1, "music")),
        status_of(CHUNKS, pending(3, 0)),
        model_holds(false),
        vectors_written(None),
    ])
    .execute();
}

#[test]
#[mantra_macros::req_test("defra.chunk.embed.deferred.status_unknown")]
fn the_embedding_status_of_an_unknown_collection_fails() {
    TestCase::from_actions(vec![EmbeddingStatus {
        collection: "Missing".into(),
        expected_error: Some("collection 'Missing' not found".into()),
        ..Default::default()
    }
    .into()])
    .execute();
}

fn as_owner() -> Common {
    Common {
        identity_seed: Some(ALICE),
        ..Default::default()
    }
}

#[test]
#[mantra_macros::req_test("defra.chunk.embed.deferred.status_access")]
fn the_embedding_status_needs_the_permission_to_get_a_collection() {
    TestCase::from_actions(vec![
        model_embedded(&[]),
        Close {
            keep_data: true,
            ..Default::default()
        }
        .into(),
        Start {
            enable_nac: true,
            common: as_owner(),
            ..Default::default()
        }
        .into(),
        AddCollection {
            sdl: embedded_schema(None),
            common: as_owner(),
            ..Default::default()
        }
        .into(),
        EmbeddingStatus {
            collection: CHUNKS.into(),
            expected_data: pending(0, 0),
            common: as_owner(),
            ..Default::default()
        }
        .into(),
        EmbeddingStatus {
            collection: CHUNKS.into(),
            expected_error: Some("not authorized to perform operation".into()),
            common: Common {
                identity_seed: Some(BOB),
                ..Default::default()
            },
            ..Default::default()
        }
        .into(),
    ])
    .execute();
}

#[test]
#[mantra_macros::req_test("defra.chunk.embed.deferred.search_meanwhile")]
fn search_skips_chunks_still_owed_a_vector() {
    TestCase::from_actions(vec![
        model_embedded(&[]),
        add_embedded_collection(None),
        add_article_about("first", &["rivers", "rivers"], None),
        vectors_written(None),
        model_holds(true),
        add_article_about("second", &["rivers", "lakes and rivers"], None),
        nearest(2, &["first", "first"], None),
        ranked(
            ", limit: 2",
            json!([
                { "title": "first", "sim": 1.0 },
                { "title": "second", "sim": null },
            ]),
        )
        .into(),
        model_holds(false),
        vectors_written(None),
        ranked(
            "",
            json!([
                { "title": m::nonempty_string(), "sim": 1.0 },
                { "title": m::nonempty_string(), "sim": 1.0 },
            ]),
        )
        .into(),
        nearest(4, &["first", "first", "second", "second"], None),
    ])
    .execute();
}

#[test]
#[mantra_macros::req_test("defra.chunk.embed.deferred.part_embedded")]
fn an_article_some_of_whose_chunks_wait_ranks_by_the_others() {
    let best = |counts| score(counts);
    TestCase::from_actions(vec![
        model_embedded(&[]),
        add_embedded_collection(None),
        AddDoc {
            collection: "Article".into(),
            doc_map: Some(json!({ "title": "edited", "body": body_about(&["music", "engines"]) })),
            common: Common {
                capture: captures([("edited", "/docID")]),
                ..Default::default()
            },
            ..Default::default()
        }
        .into(),
        add_article_about("half", &["rivers and engines"], None),
        vectors_written(None),
        model_holds(true),
        update_article("edited", &body_about(&["music", "rivers"])),
        embedding_status(pending(1, 0), None),
        ranked(
            ", limit: 2",
            json!([
                { "title": "half", "sim": best([1.0, 1.0, 0.0]) },
                { "title": "edited", "sim": best([0.0, 0.0, 1.0]) },
            ]),
        )
        .into(),
        // Not routed, so every article scores from its listed chunks.
        ranked(
            "",
            json!([
                { "title": "half", "sim": best([1.0, 1.0, 0.0]) },
                { "title": "edited", "sim": best([0.0, 0.0, 1.0]) },
            ]),
        )
        .into(),
        model_holds(false),
        vectors_written(None),
        ranked(
            ", limit: 2",
            json!([
                { "title": "edited", "sim": best([1.0, 0.0, 0.0]) },
                { "title": "half", "sim": best([1.0, 1.0, 0.0]) },
            ]),
        )
        .into(),
    ])
    .execute();
}

#[test]
#[mantra_macros::req_test("defra.chunk.embed.deferred.own_text")]
fn a_paragraph_inserted_before_an_owed_chunk_leaves_it_its_own_vector() {
    let first = chunks_about(&["rivers", "engines"]);
    let inserted = format!("{}{}", paragraph(7, "music", false), first.concat());
    let chunks = vec![
        paragraph(7, "music", false),
        first[0].clone(),
        first[1].clone(),
    ];
    TestCase::from_actions(vec![
        model_embedded(&[]),
        add_embedded_collection(None),
        model_holds(true),
        add_article(&first.concat(), "article"),
        model_is_asked(),
        update_article("article", &inserted),
        model_holds(false),
        vectors_written(None),
        model_embedded(&inputs(&chunks)),
        chunks_have_vectors(&chunks, None),
    ])
    .execute();
}

#[test]
#[mantra_macros::req_test("defra.chunk.embed.deferred.deleted")]
fn a_chunk_deleted_before_its_vector_never_gets_one() {
    let old = chunks_about(&["rivers", "engines", "rivers"]);
    let new = chunks_about(&["rivers", "music", "rivers"]);
    TestCase::from_actions(vec![
        model_embedded(&[]),
        add_embedded_collection(None),
        model_holds(true),
        add_article(&old.concat(), "article"),
        model_is_asked(),
        update_article("article", &new.concat()),
        model_holds(false),
        vectors_written(None),
        chunks_have_vectors(&new, None),
    ])
    .execute();
}

#[test]
#[mantra_macros::req_test("defra.chunk.embed.deferred.deleted")]
fn an_article_deleted_before_its_vectors_leaves_nothing_owed() {
    let later = chunks_of(1, "music");
    TestCase::from_actions(vec![
        model_embedded(&[]),
        add_embedded_collection(None),
        model_holds(true),
        add_article(&body(PARAGRAPHS, "rivers"), "article"),
        model_is_asked(),
        DeleteDoc {
            collection: "Article".into(),
            doc_id: Text::reference("article"),
            ..Default::default()
        }
        .into(),
        embedding_status(pending(0, 0), None),
        model_holds(false),
        // Once a later write's chunk is embedded, the held page has been written back.
        add_article(&body(1, "music"), "later"),
        vectors_written(None),
        chunks_have_vectors(&later, None),
        Request {
            request: format!(
                "query {{ {CHUNKS}(order: {{_alias: {{sim: DESC}}}}, limit: 2) {{
                    text sim: SIMILARITY(body_v: {{vector: [1, 0, 0]}})
                }} }}"
            )
            .into(),
            expected_data: json!({ CHUNKS: [{ "text": later[0], "sim": 0.0 }] }),
            ..Default::default()
        }
        .into(),
    ])
    .execute();
}

#[test]
#[mantra_macros::req_test("defra.chunk.embed.deferred.restart")]
fn owed_chunks_are_embedded_after_a_restart() {
    let chunks = chunks_of(PARAGRAPHS, "rivers");
    TestCase::from_actions(vec![
        model_embedded(&[]),
        NewNode {
            database_dir: Some(String::new()),
            ..Default::default()
        }
        .into(),
        add_embedded_collection(None),
        model_fails().into(),
        add_article(&body(PARAGRAPHS, "rivers"), "article"),
        Close {
            keep_data: true,
            ..Default::default()
        }
        .into(),
        model_answers().into(),
        Start {
            enable_nac: false,
            ..Default::default()
        }
        .into(),
        vectors_written(None),
        model_embedded(&inputs(&chunks)),
        chunks_have_vectors(&chunks, None),
    ])
    .execute();
}

#[test]
#[mantra_macros::req_test("defra.chunk.embed.deferred.batch")]
fn many_chunks_share_a_model_request() {
    let chunks = chunks_of(600, "rivers");
    TestCase::from_actions(vec![
        model_embedded(&[]),
        add_embedded_collection(None),
        add_article(&body(600, "rivers"), "article"),
        vectors_written(None),
        model_embedded(&inputs(&chunks)),
        EmbeddingModel {
            counts_requests: true,
            expected_data: m::object(json!({ "requests": m::length(3) })),
            ..Default::default()
        }
        .into(),
        chunks_have_vectors(&chunks, None),
    ])
    .execute();
}

#[test]
#[mantra_macros::req_test("defra.chunk.embed.deferred.refused_text")]
fn a_text_the_model_refuses_holds_up_no_other_chunk() {
    let chunks = chunks_about(&["rivers", "engines", "music"]);
    TestCase::from_actions(vec![
        model_embedded(&[]),
        EmbeddingModel {
            refuses: Some("rivers".into()),
            ..Default::default()
        }
        .into(),
        add_embedded_collection(None),
        add_article(&chunks.concat(), "article"),
        embedding_status_becomes(
            json!({
                "pending": 1,
                "failing": 1,
                "error": "embedding provider returned 400 Bad Request",
            }),
            None,
        ),
        chunks_have_vectors_but(&chunks, &["rivers"]),
    ])
    .execute();
}

#[test]
#[mantra_macros::req_test("defra.chunk.embed.deferred.wrong_length")]
fn a_vector_of_the_wrong_length_holds_up_no_other_chunk() {
    let chunks = chunks_about(&["rivers", "engines", "music"]);
    TestCase::from_actions(vec![
        model_embedded(&[]),
        EmbeddingModel {
            shortens: Some("engines".into()),
            ..Default::default()
        }
        .into(),
        add_embedded_collection(None),
        add_article(&chunks.concat(), "article"),
        embedding_status_becomes(
            json!({
                "pending": 1,
                "failing": 1,
                "error": m::substring("expects 3 dimensions, got 2"),
            }),
            None,
        ),
        chunks_have_vectors_but(&chunks, &["engines"]),
    ])
    .execute();
}

#[test]
#[mantra_macros::req_test("defra.chunk.embed.deferred.access")]
fn a_private_articles_chunks_get_their_vectors_and_stay_private() {
    let commits = |identity: Option<u64>, expected: Value| -> Actions {
        Request {
            request: Text::concat([
                Text::from(r#"query { _commits(docID: ""#),
                Text::reference("chunk"),
                Text::from(r#"", filter: {fieldName: {_eq: "body_v"}}) { fieldName } }"#),
            ]),
            expected_data: json!({ "_commits": expected }),
            common: Common {
                identity_seed: identity,
                ..Default::default()
            },
            ..Default::default()
        }
        .into()
    };
    TestCase::from_actions(vec![
        model_embedded(&[]),
        AddDACPolicy {
            policy: USER_ACP_POLICY.into(),
            expected_data: json!({ "policyID": m::nonempty_string() }),
            common: Common {
                identity_seed: Some(ALICE),
                capture: captures([("policy", "/policyID")]),
                ..Default::default()
            },
            ..Default::default()
        }
        .into(),
        AddCollection {
            sdl: embedded_schema(Some("policy")),
            ..Default::default()
        }
        .into(),
        AddDoc {
            collection: "Article".into(),
            doc_map: Some(json!({ "title": "secret", "body": body(2, "rivers") })),
            common: as_owner(),
            ..Default::default()
        }
        .into(),
        vectors_written(None),
        Request {
            request: format!("query {{ {CHUNKS} {{ _docID }} }}").into(),
            common: Common {
                identity_seed: Some(ALICE),
                capture: captures([("chunk", &format!("/data/{CHUNKS}/0/_docID"))]),
                ..Default::default()
            },
            ..Default::default()
        }
        .into(),
        nearest(2, &["secret", "secret"], Some(ALICE)),
        commits(Some(ALICE), json!([{ "fieldName": "body_v" }])),
        nearest(2, &[], Some(BOB)),
        commits(Some(BOB), json!([])),
        nearest(2, &[], None),
        commits(None, json!([])),
    ])
    .execute();
}

/// The composite commits of the document named `capture` on `node`, oldest
/// first, each with its signer.
fn signers_are(capture: &str, expected: Value, node: &str) -> Actions {
    Request {
        request: Text::concat([
            Text::from(r#"query { _commits(docID: ""#),
            Text::reference(capture),
            Text::from(
                r#"", order: {height: ASC}, filter: {fieldName: {_eq: "_C"}}) { signature { identity } } }"#,
            ),
        ]),
        expected_data: json!({ "_commits": expected }),
        common: on(Some(node)),
        ..Default::default()
    }
    .into()
}

#[test]
#[mantra_macros::req_test("defra.chunk.embed.deferred.signed")]
fn a_signing_node_signs_the_vector_update() {
    let chunks = chunks_of(1, "rivers");
    let signed = json!({ "signature": { "identity": m::same("node") } });
    let mut actions = vec![model_embedded(&[])];
    actions.extend(super::replicate_concurrent::nodes_with(
        true,
        embedded_schema(None),
    ));
    actions.extend([
        add_article_on(&body(1, "rivers"), "article", Some("db0")),
        vectors_written(Some("db0")),
        Request {
            request: format!("query {{ {CHUNKS} {{ _docID }} }}").into(),
            common: Common {
                node: Some("db0".into()),
                capture: captures([("chunk", &format!("/data/{CHUNKS}/0/_docID"))]),
                ..Default::default()
            },
            ..Default::default()
        }
        .into(),
        signers_are("article", json!([signed]), "db0"),
        signers_are("chunk", json!([{ "signature": null }, signed]), "db0"),
        super::replicate_concurrent::connect(),
        super::replicate_concurrent::sync("Article", vec![Text::reference("article")], "db1"),
        eventually(chunks_have_vectors(&chunks, Some("db1"))),
        signers_are("chunk", json!([{ "signature": null }, signed]), "db1"),
    ]);
    without_default_node(actions).execute();
}

#[test]
#[mantra_macros::req_test("defra.chunk.embed.deferred.signed")]
fn a_node_that_does_not_sign_writes_the_vector_update_unsigned() {
    TestCase::from_actions(vec![
        model_embedded(&[]),
        NewNode {
            common: on(Some("db0")),
            ..Default::default()
        }
        .into(),
        add_embedded_collection(Some("db0")),
        add_article_on(&body(1, "rivers"), "article", Some("db0")),
        vectors_written(Some("db0")),
        Request {
            request: format!("query {{ {CHUNKS} {{ _docID }} }}").into(),
            common: Common {
                node: Some("db0".into()),
                capture: captures([("chunk", &format!("/data/{CHUNKS}/0/_docID"))]),
                ..Default::default()
            },
            ..Default::default()
        }
        .into(),
        signers_are(
            "chunk",
            json!([{ "signature": null }, { "signature": null }]),
            "db0",
        ),
    ])
    .execute();
}

/// Every chunk owed is failing, so the notes of the article are in the log and
/// no vector was written.
fn owed_and_failing(paragraphs: usize) -> Actions {
    embedding_status_becomes(
        json!({
            "pending": paragraphs,
            "failing": paragraphs,
            "error": MODEL_FAILED,
        }),
        None,
    )
}

#[test]
#[mantra_macros::req_test("defra.chunk.embed.deferred.truncated")]
fn truncating_an_article_while_its_chunks_wait_leaves_nothing_owed() {
    let later = chunks_of(1, "music");
    TestCase::from_actions(vec![
        model_embedded(&[]),
        add_embedded_collection(None),
        model_fails().into(),
        add_article(&body(PARAGRAPHS, "rivers"), "article"),
        owed_and_failing(PARAGRAPHS),
        Truncate {
            collection: "Article".into(),
            ..Default::default()
        }
        .into(),
        embedding_status(pending(0, 0), None),
        model_answers().into(),
        add_article(&body(1, "music"), "later"),
        vectors_written(None),
        // Only the later write's chunk was asked for; the truncated ones were
        // dropped without a request.
        model_embedded(&inputs(&later)),
        chunks_have_vectors(&later, None),
    ])
    .execute();
}

#[test]
#[mantra_macros::req_test("defra.chunk.embed.deferred.truncated")]
fn purging_an_article_while_its_chunks_wait_leaves_nothing_owed() {
    let later = chunks_of(1, "music");
    TestCase::from_actions(vec![
        model_embedded(&[]),
        add_embedded_collection(None),
        model_fails().into(),
        add_article(&body(PARAGRAPHS, "rivers"), "article"),
        owed_and_failing(PARAGRAPHS),
        PurgeDocs {
            collection: "Article".into(),
            doc_ids: vec![Text::reference("article")],
            expected_count: Some(1),
            ..Default::default()
        }
        .into(),
        embedding_status(pending(0, 0), None),
        model_answers().into(),
        add_article(&body(1, "music"), "later"),
        vectors_written(None),
        model_embedded(&inputs(&later)),
        chunks_have_vectors(&later, None),
    ])
    .execute();
}

#[test]
#[mantra_macros::req_test("defra.chunk.embed.deferred.truncated")]
fn deleting_a_collection_while_its_chunks_wait_leaves_nothing_owed() {
    let later = chunks_of(1, "music");
    TestCase::from_actions(vec![
        model_embedded(&[]),
        add_embedded_collection(None),
        model_fails().into(),
        add_article(&body(PARAGRAPHS, "rivers"), "article"),
        owed_and_failing(PARAGRAPHS),
        Truncate {
            collection: "Article".into(),
            ..Default::default()
        }
        .into(),
        DeleteCollection {
            names: vec!["Article".into()],
            ..Default::default()
        }
        .into(),
        EmbeddingStatus {
            collection: CHUNKS.into(),
            expected_error: Some(format!("collection '{CHUNKS}' not found")),
            ..Default::default()
        }
        .into(),
        model_answers().into(),
        // The schema added again keeps the old number; what it owes is its own.
        add_embedded_collection(None),
        add_article(&body(1, "music"), "later"),
        vectors_written(None),
        model_embedded(&inputs(&later)),
        chunks_have_vectors(&later, None),
    ])
    .execute();
}
