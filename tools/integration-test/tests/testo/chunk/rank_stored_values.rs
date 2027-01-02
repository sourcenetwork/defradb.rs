//! A chunked embedding scores the `Float32` values it stores, for the parent
//! ranked by its chunks and for the passage itself (`defra.chunk.rank.stored_values`).

use integration_test::actions::{AddCollection, EmbeddingModel, Request};
use integration_test::scenario::Common;
use integration_test::test_case::TestCase;
use serde_json::json;

use super::embed_support::{article_schema, vectors_written};
use super::rank_support::{add_article, body_about, ranked};
use super::support::CHUNKS;

/// What `0.1` reads as once stored in 32 bits.
const STORED_TENTH: f64 = 0.100_000_001_490_116_12;

#[test]
#[mantra_macros::req_test("defra.chunk.rank.stored_values")]
fn chunk_similarity_scores_stored_float32_values() {
    TestCase::from_actions(vec![
        EmbeddingModel {
            fixed_vector: Some(vec![0.1, 0.0, 0.0]),
            expected_data: json!({ "embedded": [] }),
            common: Common {
                unordered: vec!["/embedded".into()],
                ..Default::default()
            },
            ..Default::default()
        }
        .into(),
        AddCollection {
            sdl: article_schema(None, "dimensions: 3, flat: {metric: DOT}", "", ""),
            ..Default::default()
        }
        .into(),
        add_article(
            json!({ "title": "tenth", "body": body_about(&["rivers"]) }),
            None,
            None,
        ),
        vectors_written(None),
        ranked(
            ", limit: 1",
            json!([{ "title": "tenth", "sim": STORED_TENTH }]),
        )
        .into(),
        Request {
            request: format!(
                "query {{ {CHUNKS}(order: {{_alias: {{sim: DESC}}}}, limit: 1) {{
                    sim: SIMILARITY(body_v: {{vector: [1, 0, 0]}})
                }} }}"
            )
            .into(),
            expected_data: json!({ CHUNKS: [{ "sim": STORED_TENTH }] }),
            ..Default::default()
        }
        .into(),
    ])
    .execute();
}
