//! A source filter keeps only the passages of the matching articles
//! (`defra.chunk.fts.source`).

use integration_test::actions::Request;
use integration_test::test_case::TestCase;
use serde_json::json;

use super::fts_support::{add_indexed_collection, indexed_schema, scoring, unordered_chunks};
use super::rank_support::add_article_about;
use super::support::CHUNKS;

#[test]
#[mantra_macros::req_test("defra.chunk.fts.source")]
fn a_source_filter_keeps_only_the_matching_articles_passages() {
    TestCase::from_actions(vec![
        add_indexed_collection(indexed_schema(), None),
        add_article_about("rivers", &["rivers"], None),
        add_article_about("rivers again", &["rivers"], None),
        add_article_about("undescribed", &["engines"], None),
        Request {
            request: format!(
                r#"query {{ {CHUNKS}(
                    filter: {{source: {{title: {{_eq: "rivers"}}}}}}
                ) {{
                    text
                    score: BM25(query: "rivers", fields: ["text"])
                }} }}"#
            )
            .into(),
            expected_data: json!({ CHUNKS: [scoring(0, "rivers", true)] }),
            common: unordered_chunks(),
            ..Default::default()
        }
        .into(),
    ])
    .execute();
}

#[test]
#[mantra_macros::req_test("defra.chunk.fts.source")]
fn a_source_filter_that_matches_nothing_scores_no_passage() {
    TestCase::from_actions(vec![
        add_indexed_collection(indexed_schema(), None),
        add_article_about("rivers", &["rivers"], None),
        Request {
            request: format!(
                r#"query {{ {CHUNKS}(
                    filter: {{source: {{title: {{_eq: "missing"}}}}}}
                ) {{
                    text
                    score: BM25(query: "rivers", fields: ["text"])
                }} }}"#
            )
            .into(),
            expected_data: json!({ CHUNKS: [] }),
            common: unordered_chunks(),
            ..Default::default()
        }
        .into(),
    ])
    .execute();
}

#[test]
#[mantra_macros::req_test("defra.chunk.fts.source")]
fn a_source_filter_ranks_the_matching_articles_passages_alone() {
    TestCase::from_actions(vec![
        add_indexed_collection(indexed_schema(), None),
        add_article_about("many", &["rivers rivers rivers"], None),
        add_article_about("one", &["rivers"], None),
        Request {
            request: format!(
                r#"query {{ {CHUNKS}(
                    filter: {{source: {{title: {{_eq: "one"}}}}}},
                    order: {{_alias: {{score: DESC}}}},
                    limit: 1
                ) {{
                    text
                    score: BM25(query: "rivers", fields: ["text"])
                }} }}"#
            )
            .into(),
            expected_data: json!({ CHUNKS: [scoring(0, "rivers", true)] }),
            common: unordered_chunks(),
            ..Default::default()
        }
        .into(),
    ])
    .execute();
}
