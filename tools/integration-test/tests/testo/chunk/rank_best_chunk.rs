//! A similarity query on articles ranks each by its best chunk, through the
//! chunk vector index (`defra.chunk.rank.best_chunk`).

use integration_test::test_case::TestCase;
use serde_json::json;

use super::embed_support::{add_embedded_collection, model_embedded, vectors_written};
use super::rank_support::{
    add_article_about, explained, ranked, score, ARTICLE_FIELDS, CHUNK_FIELDS, CHUNK_VECTOR_INDEX,
};

#[test]
#[mantra_macros::req_test("defra.chunk.rank.best_chunk")]
fn articles_rank_by_their_best_chunk_through_the_chunk_index() {
    TestCase::from_actions(vec![
        model_embedded(&[]),
        add_embedded_collection(None),
        add_article_about("late", &["music", "rivers"], None),
        add_article_about("half", &["rivers and engines"], None),
        add_article_about("music", &["music", "music"], None),
        vectors_written(None),
        ranked(
            ", limit: 2",
            json!([
                { "title": "late", "sim": score([1.0, 0.0, 0.0]) },
                { "title": "half", "sim": score([1.0, 1.0, 0.0]) },
            ]),
        )
        .into(),
        // The two nearest chunks and their two articles; the late article's music chunk is never read.
        explained(
            ", limit: 2",
            json!({
                "iterations": 3,
                "docFetches": 4,
                "fieldFetches": 2 * CHUNK_FIELDS + 2 * ARTICLE_FIELDS,
                "indexFetches": 1,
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
        vectors_written(None),
        ranked(
            ", limit: 1, offset: 1",
            json!([{ "title": "half", "sim": score([1.0, 1.0, 0.0]) }]),
        )
        .into(),
    ])
    .execute();
}

#[test]
#[mantra_macros::req_test("defra.chunk.rank.distinct_candidates")]
fn many_near_chunks_do_not_hide_the_next_article() {
    const NEAR: usize = 16;
    let mut actions = vec![
        model_embedded(&[]),
        add_embedded_collection(None),
        add_article_about("near", &["rivers"; NEAR], None),
        add_article_about("next", &["rivers and engines"], None),
    ];
    for n in 0..8 {
        actions.push(add_article_about(&format!("far {n}"), &["music"], None));
    }
    actions.extend([
        vectors_written(None),
        ranked(
            ", limit: 2",
            json!([
                { "title": "near", "sim": score([1.0, 0.0, 0.0]) },
                { "title": "next", "sim": score([1.0, 1.0, 0.0]) },
            ]),
        )
        .into(),
        explained(
            ", limit: 2",
            json!({
                "iterations": 3,
                // The first search reads two of the near chunks and their
                // article; the scoped second search reads "next" and one far
                // chunk, which proves no unread chunk ties with "next", and
                // their articles. None of the other near chunks is read.
                "docFetches": 7,
                "fieldFetches": 4 * CHUNK_FIELDS + 3 * ARTICLE_FIELDS,
                "indexFetches": 3,
                "vectorIndex": CHUNK_VECTOR_INDEX,
            }),
        )
        .into(),
    ]);
    TestCase::from_actions(actions).execute();
}

#[test]
#[mantra_macros::req_test("defra.chunk.rank.hnsw_breadth")]
fn default_hnsw_finds_the_match_among_repeated_chunks() {
    let mut topics = ["music"; 41];
    topics[0] = "rivers";
    TestCase::from_actions(vec![
        model_embedded(&[]),
        add_embedded_collection(None),
        add_article_about("music", &["music"], None),
        add_article_about("mixed", &topics, None),
        vectors_written(None),
        ranked(
            ", limit: 1",
            json!([{ "title": "mixed", "sim": score([1.0, 0.0, 0.0]) }]),
        )
        .into(),
    ])
    .execute();
}
