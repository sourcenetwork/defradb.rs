//! `groupBy: [_sourceID]` ranks each article by its best passage and shows that
//! article's passages by their own score (`defra.chunk.fts.grouped`).

use integration_test::actions::{Actions, Request};
use integration_test::m;
use integration_test::test_case::TestCase;
use serde_json::json;

use super::fts_support::{add_indexed_collection, indexed_schema, not_scoring, scoring};
use super::rank_support::{add_article, body_about};
use super::support::CHUNKS;

/// An article titled `title` with a paragraph per topic, its docID named `title`.
fn article(title: &str, topics: &[&str]) -> Actions {
    add_article(
        json!({ "title": title, "body": body_about(topics) }),
        None,
        Some(title),
    )
}

#[test]
#[mantra_macros::req_test("defra.chunk.fts.grouped")]
fn grouped_bm25_limits_the_articles_and_orders_their_passages() {
    TestCase::from_actions(vec![
        add_indexed_collection(indexed_schema(), None),
        article("weak", &["rivers", "engines"]),
        article("strong", &["rivers rivers", "engines"]),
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
                { "book": m::r("strong"), "passages": [
                    scoring(0, "rivers rivers", false),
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
        article("weak", &["rivers"]),
        article("strong", &["rivers rivers"]),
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
            // The best passage leads, so "strong" comes first whatever its docID.
            expected_data: json!({ CHUNKS: [
                { "_sourceID": m::r("strong"), "GROUP": [
                    scoring(0, "rivers rivers", true),
                ] },
                { "_sourceID": m::r("weak"), "GROUP": [
                    scoring(0, "rivers", true),
                ] },
            ] }),
            ..Default::default()
        }
        .into(),
    ])
    .execute();
}
