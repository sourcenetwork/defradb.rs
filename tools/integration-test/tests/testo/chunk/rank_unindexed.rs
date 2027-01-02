//! A COSINE index holds no entry for a vector with no direction, but its chunk
//! still scores its article (`defra.chunk.rank.unindexed`).

use integration_test::actions::{Actions, AddCollection, Request};
use integration_test::m;
use integration_test::test_case::TestCase;
use serde_json::{json, Value};

use super::embed_support::{article_schema, model_embedded, vectors_written};
use super::rank_support::{
    add_article, add_article_about, explained, ranked, score, ARTICLE_FIELDS, CHUNK_FIELDS,
    CHUNK_VECTOR_INDEX,
};

fn collection() -> Actions {
    AddCollection {
        sdl: article_schema(None, "dimensions: 3, flat: {metric: COSINE}", "", ""),
        ..Default::default()
    }
    .into()
}

/// The score of a paragraph about stones, which none of the model's words describe.
const NO_DIRECTION: [f64; 3] = [0.0, 0.0, 0.0];

#[test]
#[mantra_macros::req_test("defra.chunk.rank.unindexed")]
fn an_article_whose_only_chunk_has_no_index_entry_keeps_its_score() {
    TestCase::from_actions(vec![
        model_embedded(&[]),
        collection(),
        add_article_about("rivers", &["rivers"], None),
        add_article_about("stones", &["stones"], None),
        add_article(json!({ "title": "empty" }), None, None),
        vectors_written(None),
        ranked(
            ", limit: 5",
            json!([
                { "title": "rivers", "sim": score([1.0, 0.0, 0.0]) },
                { "title": "stones", "sim": score(NO_DIRECTION) },
                { "title": "empty", "sim": Value::Null },
            ]),
        )
        .into(),
        // The index returns the rivers chunk. One more index read names the
        // stones chunk, the only one read for the fallback.
        explained(
            ", limit: 5",
            json!({
                "iterations": 4,
                "docFetches": 1 + 1 + 3 + 1,
                "fieldFetches": 2 * CHUNK_FIELDS + 3 * ARTICLE_FIELDS + 1,
                "indexFetches": 2,
                "vectorIndex": CHUNK_VECTOR_INDEX,
                "fallback": "ranOut",
            }),
        )
        .into(),
    ])
    .execute();
}

#[test]
#[mantra_macros::req_test("defra.chunk.rank.unindexed")]
fn a_chunk_with_no_index_entry_can_be_its_articles_best() {
    let away = [-1.0, 0.0, 0.0];
    let sim = |counts: [f64; 3]| m::similarity_score("COSINE", json!(counts), json!(away));
    TestCase::from_actions(vec![
        model_embedded(&[]),
        collection(),
        add_article_about("rivers", &["rivers"], None),
        add_article_about("both", &["rivers", "stones"], None),
        vectors_written(None),
        Request {
            request: "query { Article(order: {_alias: {sim: DESC}}, limit: 5) {
                title
                sim: SIMILARITY(body_v: {vector: [-1, 0, 0]})
            } }"
            .into(),
            expected_data: json!({ "Article": [
                { "title": "both", "sim": sim(NO_DIRECTION) },
                { "title": "rivers", "sim": sim([1.0, 0.0, 0.0]) },
            ] }),
            ..Default::default()
        }
        .into(),
    ])
    .execute();
}
