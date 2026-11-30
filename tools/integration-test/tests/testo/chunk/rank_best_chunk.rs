//! A similarity query on articles ranks each by its best chunk, through the
//! chunk vector index (`defra.chunk.rank.best_chunk`).

use integration_test::actions::Request;
use integration_test::test_case::TestCase;
use serde_json::json;

use super::embed_support::{add_embedded_collection, model_embedded, paragraph};
use super::rank_support::{
    add_article_about, explained, ranked, score, ARTICLE_FIELDS, CHUNK_FIELDS, CHUNK_VECTOR_INDEX,
};
use super::support::CHUNKS;

#[test]
#[mantra_macros::req_test("defra.chunk.rank.best_chunk")]
fn articles_rank_by_their_best_chunk_through_the_chunk_index() {
    TestCase::from_actions(vec![
        model_embedded(&[]),
        add_embedded_collection(None),
        add_article_about("late", &["music", "rivers"], None),
        add_article_about("half", &["rivers and engines"], None),
        add_article_about("music", &["music", "music"], None),
        ranked(
            ", limit: 2",
            json!([
                { "title": "late", "sim": score([1.0, 0.0, 0.0]) },
                { "title": "half", "sim": score([1.0, 1.0, 0.0]) },
            ]),
        )
        .into(),
        // The two nearest chunks and their two articles, then one index lookup for both
        // articles, which reads only the late article's music chunk, the one the search hadn't seen.
        explained(
            ", limit: 2",
            json!({
                "iterations": 3,
                "docFetches": 5,
                "fieldFetches": 3 * CHUNK_FIELDS + 2 * ARTICLE_FIELDS,
                "indexFetches": 2,
                "vectorIndex": CHUNK_VECTOR_INDEX,
            }),
        )
        .into(),
    ])
    .execute();
}

#[test]
#[mantra_macros::req_test("defra.chunk.rank.offset")]
fn an_offset_skips_the_best_articles() {
    TestCase::from_actions(vec![
        model_embedded(&[]),
        add_embedded_collection(None),
        add_article_about("late", &["music", "rivers"], None),
        add_article_about("half", &["rivers and engines"], None),
        add_article_about("music", &["music", "music"], None),
        ranked(
            ", limit: 1, offset: 1",
            json!([{ "title": "half", "sim": score([1.0, 1.0, 0.0]) }]),
        )
        .into(),
    ])
    .execute();
}

#[test]
#[mantra_macros::req_test("defra.chunk.rank.hnsw_small_index")]
fn default_hnsw_finds_the_only_matching_chunk_among_duplicates() {
    let mut topics = ["music"; 41];
    topics[0] = "rivers";
    TestCase::from_actions(vec![
        model_embedded(&[]),
        add_embedded_collection(None),
        add_article_about("mixed", &topics, None),
        add_article_about("music", &["music"], None),
        Request {
            request: format!(
                "query {{ {CHUNKS}(order: {{_alias: {{sim: DESC}}}}, limit: 1) {{
                    text
                    sim: SIMILARITY(body_v: {{vector: [1, 0, 0]}})
                }} }}"
            )
            .into(),
            expected_data: json!({
                CHUNKS: [{ "text": paragraph(0, "rivers", false), "sim": 1.0 }]
            }),
            ..Default::default()
        }
        .into(),
        ranked(
            ", limit: 1",
            json!([{ "title": "mixed", "sim": score([1.0, 0.0, 0.0]) }]),
        )
        .into(),
    ])
    .execute();
}
