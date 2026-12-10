//! `groupBy: [_sourceID]` ranks each article's passages by their own score
//! (`defra.chunk.fts.grouped`).

use integration_test::actions::Request;
use integration_test::m;
use integration_test::test_case::TestCase;
use serde_json::json;

use super::fts_support::{
    add_article_about, add_indexed_collection, indexed_schema, not_scoring, scoring,
    unordered_chunks,
};
use super::support::CHUNKS;

#[test]
#[mantra_macros::req_test("defra.chunk.fts.grouped")]
fn grouped_bm25_limits_the_articles_and_orders_their_passages() {
    TestCase::from_actions(vec![
        add_indexed_collection(indexed_schema(), None),
        add_article_about("few", &["rivers", "engines"], None),
        add_article_about("few again", &["rivers", "engines"], None),
        Request {
            request: format!(
                r#"query {{ {CHUNKS}(groupBy: [_sourceID], limit: 1) {{
                    book: _sourceID
                    passages: GROUP(limit: 2, order: {{_alias: {{score: DESC}}}}) {{
                        text
                        score: BM25(query: "rivers", fields: ["text"])
                    }}
                }} }}"#
            )
            .into(),
            expected_data: json!({ CHUNKS: [
                { "book": m::nonempty_string(), "passages": [
                    scoring(0, "rivers", false),
                    not_scoring(1, "engines", true),
                ] },
            ] }),
            ..Default::default()
        }
        .into(),
    ])
    .execute();
}

#[test]
#[mantra_macros::req_test("defra.chunk.fts.grouped")]
fn grouped_bm25_shows_a_matching_passage_for_each_article() {
    TestCase::from_actions(vec![
        add_indexed_collection(indexed_schema(), None),
        add_article_about("one", &["engines", "rivers rivers"], None),
        add_article_about("two", &["engines", "rivers rivers"], None),
        Request {
            request: format!(
                r#"query {{ {CHUNKS}(groupBy: [_sourceID], limit: 2) {{
                    _sourceID
                    GROUP(limit: 1, order: {{_alias: {{score: DESC}}}}) {{
                        text
                        score: BM25(query: "rivers", fields: ["text"])
                    }}
                }} }}"#
            )
            .into(),
            expected_data: json!({ CHUNKS: [
                { "_sourceID": m::nonempty_string(), "GROUP": [
                    scoring(1, "rivers rivers", true),
                ] },
                { "_sourceID": m::nonempty_string(), "GROUP": [
                    scoring(1, "rivers rivers", true),
                ] },
            ] }),
            common: unordered_chunks(),
            ..Default::default()
        }
        .into(),
    ])
    .execute();
}
