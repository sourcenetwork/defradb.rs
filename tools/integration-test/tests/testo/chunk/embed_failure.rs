//! A model that fails, or is not there, leaves the chunks owed
//! (`defra.chunk.embed.failure`, `defra.chunk.embed.unreachable`).

use integration_test::actions::{AddCollection, EmbeddingModel};
use integration_test::m;
use integration_test::test_case::TestCase;
use serde_json::json;

use super::embed_support::{
    add_embedded_collection, chunks_have_no_vectors, chunks_have_vectors, chunks_of,
    embedding_status_becomes, model_embedded, vectors_written,
};
use super::support::{add_article, body};

const PARAGRAPHS: usize = 3;

/// The model's answer is empty, so nothing follows the colon.
pub const MODEL_FAILED: &str = "embedding provider returned 500 Internal Server Error: ";

pub fn model_fails() -> EmbeddingModel {
    EmbeddingModel {
        failing: Some(true),
        ..Default::default()
    }
}

pub fn model_answers() -> EmbeddingModel {
    EmbeddingModel {
        failing: Some(false),
        ..Default::default()
    }
}

#[test]
#[mantra_macros::req_test("defra.chunk.embed.failure")]
fn a_failing_model_leaves_the_chunks_owed_until_it_answers() {
    let chunks = chunks_of(PARAGRAPHS, "rivers");
    TestCase::from_actions(vec![
        model_embedded(&[]),
        add_embedded_collection(None),
        model_fails().into(),
        add_article(&body(PARAGRAPHS, "rivers"), "article"),
        chunks_have_no_vectors(&chunks, None),
        embedding_status_becomes(
            json!({ "pending": PARAGRAPHS, "failing": PARAGRAPHS, "error": MODEL_FAILED }),
            None,
        ),
        model_answers().into(),
        vectors_written(None),
        chunks_have_vectors(&chunks, None),
    ])
    .execute();
}

#[test]
#[mantra_macros::req_test("defra.chunk.embed.unreachable")]
fn a_node_with_no_model_running_leaves_the_chunks_owed() {
    TestCase::from_actions(vec![
        AddCollection {
            sdl: r#"type Article {
                title: String
                body: String @chunk(maxChars: 64)
                body_v: [Float32!] @embedding(fields: ["body"], provider: "openai", model: "m", url: "http://127.0.0.1:1") @index(vector: {dimensions: 3})
            }"#
            .into(),
            ..Default::default()
        }
        .into(),
        add_article(&body(PARAGRAPHS, "rivers"), "article"),
        chunks_have_no_vectors(&chunks_of(PARAGRAPHS, "rivers"), None),
        embedding_status_becomes(
            json!({
                "pending": PARAGRAPHS,
                "failing": PARAGRAPHS,
                "error": m::nonempty_string(),
            }),
            None,
        ),
        chunks_have_no_vectors(&chunks_of(PARAGRAPHS, "rivers"), None),
    ])
    .execute();
}
