//! A `@fulltext` on a chunked field ranks its passages, not the parent text
//! (`defra.chunk.fts.search`).

use integration_test::actions::Request;
use integration_test::m;
use integration_test::test_case::TestCase;
use serde_json::json;

use super::fts_support::{
    add_indexed_collection, indexed_schema, not_scoring, scoring, unordered_chunks,
};
use super::rank_support::add_article_about;
use super::support::CHUNKS;

#[test]
#[mantra_macros::req_test("defra.chunk.fts.search")]
fn bm25_ranks_the_passages_that_hold_the_term() {
    TestCase::from_actions(vec![
        add_indexed_collection(indexed_schema(), None),
        add_article_about("few", &["rivers"], None),
        add_article_about("many", &["rivers rivers rivers"], None),
        add_article_about("none", &["engines"], None),
        Request {
            request: format!(
                r#"query {{ {CHUNKS}(order: {{_alias: {{score: DESC}}}}, limit: 2) {{
                    text
                    score: BM25(query: "rivers", fields: ["text"])
                }} }}"#
            )
            .into(),
            expected_data: json!({ CHUNKS: [
                scoring(0, "rivers rivers rivers", true),
                scoring(0, "rivers", true),
            ] }),
            ..Default::default()
        }
        .into(),
    ])
    .execute();
}

#[test]
#[mantra_macros::req_test("defra.chunk.fts.search")]
fn a_passage_without_the_term_scores_zero() {
    TestCase::from_actions(vec![
        add_indexed_collection(indexed_schema(), None),
        add_article_about("mixed", &["rivers", "engines"], None),
        Request {
            request: format!(
                r#"query {{ {CHUNKS}(filter: {{_alias: {{score: {{_gt: 0}}}}}}) {{
                    text
                    score: BM25(query: "rivers", fields: ["text"])
                }} }}"#
            )
            .into(),
            expected_data: json!({ CHUNKS: [scoring(0, "rivers", false)] }),
            common: unordered_chunks(),
            ..Default::default()
        }
        .into(),
    ])
    .execute();
}

#[test]
#[mantra_macros::req_test("defra.chunk.fts.search")]
fn every_passage_shows_its_score() {
    TestCase::from_actions(vec![
        add_indexed_collection(indexed_schema(), None),
        add_article_about("mixed", &["rivers", "engines"], None),
        Request {
            request: format!(
                r#"query {{ {CHUNKS} {{
                    text
                    score: BM25(query: "rivers", fields: ["text"])
                }} }}"#
            )
            .into(),
            expected_data: json!({ CHUNKS: [
                scoring(0, "rivers", false),
                not_scoring(1, "engines", true),
            ] }),
            common: unordered_chunks(),
            ..Default::default()
        }
        .into(),
    ])
    .execute();
}

#[test]
#[mantra_macros::req_test("defra.chunk.fts.search")]
fn a_score_is_positive_for_a_matching_passage() {
    TestCase::from_actions(vec![
        add_indexed_collection(indexed_schema(), None),
        add_article_about("rivers", &["rivers"], None),
        Request {
            request: format!(
                r#"query {{ {CHUNKS} {{ score: BM25(query: "rivers", fields: ["text"]) }} }}"#
            )
            .into(),
            expected_data: json!({ CHUNKS: [{ "score": m::positive() }] }),
            common: unordered_chunks(),
            ..Default::default()
        }
        .into(),
    ])
    .execute();
}
