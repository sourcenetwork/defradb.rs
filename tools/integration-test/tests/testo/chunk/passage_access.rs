//! A page of passages holds only chunks the reader may read, and an execute
//! explain tells nothing of the others (`defra.chunk.passage.access`,
//! `defra.chunk.passage.hidden_counts`).

use integration_test::actions::{
    Actions, AddDACActorRelationship, AddDACPolicy, DeleteDACActorRelationship, DeleteDoc, Request,
    UpdateDoc,
};
use integration_test::m;
use integration_test::scenario::{captures, Common, Text};
use integration_test::test_case::TestCase;
use integration_test::USER_ACP_POLICY;
use serde_json::{json, Value};

use super::access_support::{ALICE, BOB};
use super::embed_support::{model_embedded, paragraph};
use super::passage_support::{add_exact_collection, explained_passages, passages_as};
use super::rank_support::{
    add_article, add_article_about, body_about, score, CHUNK_FIELDS, CHUNK_VECTOR_INDEX,
};
use super::support::CHUNKS;

/// Alice's paragraphs, all nearer than the public one, so Bob's page widens past each.
const SECRETS: usize = 20;

fn as_alice() -> Common {
    Common {
        identity_seed: Some(ALICE),
        ..Default::default()
    }
}

/// Alice's article about rivers under a local policy.
fn alice_secret() -> Vec<Actions> {
    vec![
        model_embedded(&[]),
        AddDACPolicy {
            policy: USER_ACP_POLICY.into(),
            expected_data: json!({ "policyID": m::nonempty_string() }),
            common: Common {
                capture: captures([("policy", "/policyID")]),
                ..as_alice()
            },
            ..Default::default()
        }
        .into(),
        add_exact_collection(Some("policy"), None),
        add_article(
            json!({ "title": "secret", "body": body_about(&["rivers"; SECRETS]) }),
            Some(ALICE),
            Some("secret"),
        ),
    ]
}

/// The same, and a public article about engines, created with no identity.
fn alice_secret_and_public() -> Vec<Actions> {
    let mut actions = alice_secret();
    actions.push(add_article_about("public", &["engines"], None));
    actions
}

fn secret() -> Value {
    json!([{ "text": m::nonempty_string(), "sim": score([1.0, 0.0, 0.0]) }])
}

fn public() -> Value {
    json!([{ "text": paragraph(0, "engines", true), "sim": score([0.0, 1.0, 0.0]) }])
}

fn nearest_to(vector: &str, expected: Value) -> Actions {
    Request {
        request: format!(
            "query {{ {CHUNKS}(order: {{_alias: {{sim: DESC}}}}, limit: 1) {{
                sim: SIMILARITY(body_v: {{vector: {vector}}}) source {{ title }}
            }} }}"
        )
        .into(),
        expected_data: json!({ CHUNKS: expected }),
        common: as_alice(),
        ..Default::default()
    }
    .into()
}

#[test]
#[mantra_macros::req_test("defra.chunk.passage.access")]
#[ignore = "a document created without an identity under a document policy is the node own document (defra.acp.relationship_collection.create), not a public one"]
fn a_page_holds_only_chunks_the_reader_may_read() {
    let mut actions = alice_secret_and_public();
    actions.extend([
        passages_as(", limit: 1", secret(), Some(ALICE)),
        passages_as(", limit: 1", public(), Some(BOB)),
        passages_as(", limit: 1", public(), None),
        AddDACActorRelationship {
            collection: "Article".into(),
            doc_id: Text::reference("secret"),
            relation: "reader".into(),
            target_identity_seed: Some(BOB),
            expected_data: json!({ "existedAlready": false }),
            common: as_alice(),
            ..Default::default()
        }
        .into(),
        passages_as(", limit: 1", secret(), Some(BOB)),
        DeleteDACActorRelationship {
            collection: "Article".into(),
            doc_id: Text::reference("secret"),
            relation: "reader".into(),
            target_identity_seed: Some(BOB),
            expected_data: json!({ "recordFound": true }),
            common: as_alice(),
            ..Default::default()
        }
        .into(),
        passages_as(", limit: 1", public(), Some(BOB)),
        passages_as(", limit: 1", secret(), Some(ALICE)),
    ]);
    TestCase::from_actions(actions).execute();
}

#[test]
#[mantra_macros::req_test("defra.chunk.passage.access")]
#[ignore = "a document created without an identity under a document policy is the node own document (defra.acp.relationship_collection.create), not a public one"]
fn a_deleted_article_and_a_replaced_paragraph_leave_the_page() {
    let mut actions = alice_secret_and_public();
    actions.extend([
        UpdateDoc {
            collection: "Article".into(),
            doc_id: Text::reference("secret"),
            doc_map: json!({ "body": body_about(&["music"]) }),
            common: as_alice(),
            ..Default::default()
        }
        .into(),
        nearest_to(
            "[1, 0, 0]",
            json!([{ "sim": 0.0, "source": { "title": m::nonempty_string() } }]),
        ),
        nearest_to(
            "[0, 0, 1]",
            json!([{ "sim": 1.0, "source": { "title": "secret" } }]),
        ),
        DeleteDoc {
            collection: "Article".into(),
            doc_id: Text::reference("secret"),
            common: as_alice(),
            ..Default::default()
        }
        .into(),
        nearest_to(
            "[0, 0, 1]",
            json!([{ "sim": 0.0, "source": { "title": "public" } }]),
        ),
        passages_as(", limit: 1", public(), Some(ALICE)),
    ]);
    TestCase::from_actions(actions).execute();
}

/// A scan that handed up `rows` chunks, as a reader under read rules is told.
fn shown(rows: u64) -> Value {
    json!({
        "iterations": rows + 1,
        "docFetches": rows,
        "fieldFetches": rows * CHUNK_FIELDS,
        "indexFetches": rows.min(1),
        "vectorIndex": CHUNK_VECTOR_INDEX,
    })
}

#[test]
#[mantra_macros::req_test("defra.chunk.passage.hidden_counts")]
#[ignore = "a document created without an identity under a document policy is the node own document (defra.acp.relationship_collection.create), not a public one"]
fn execute_explain_counts_only_the_passages_shown() {
    let mut actions = alice_secret();
    actions.extend([
        passages_as(", limit: 1", json!([]), Some(BOB)),
        explained_passages(", limit: 1", "text", shown(0), Some(BOB)),
        add_article_about("public", &["engines"], None),
        explained_passages(", limit: 1", "text", shown(1), Some(ALICE)),
        explained_passages(", limit: 1", "text", shown(1), Some(BOB)),
        // Bob sees one chunk, so his page of two is short and every chunk is read.
        explained_passages(", limit: 2", "text", shown(1), Some(BOB)),
    ]);
    TestCase::from_actions(actions).execute();
}
