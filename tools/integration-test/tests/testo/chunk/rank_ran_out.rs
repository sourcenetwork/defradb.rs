//! An index that ran out scores every article from the chunks it returned
//! (`defra.chunk.rank.ran_out`).

use integration_test::actions::AddCollection;
use integration_test::test_case::TestCase;
use serde_json::{json, Value};

use super::embed_support::{article_schema, model_embedded, vectors_written};
use super::rank_support::{
    add_article, add_article_about, explained, ranked, score, ARTICLE_FIELDS, CHUNK_FIELDS,
    CHUNK_VECTOR_INDEX,
};

#[test]
#[mantra_macros::req_test("defra.chunk.rank.ran_out")]
fn an_index_that_ran_out_scores_every_article_from_what_it_returned() {
    TestCase::from_actions(vec![
        model_embedded(&[]),
        AddCollection {
            sdl: article_schema(None, "dimensions: 3, flat: {metric: COSINE}", "", ""),
            ..Default::default()
        }
        .into(),
        add_article_about("long", &["rivers", "music", "music"], None),
        add_article_about("half", &["rivers and engines"], None),
        // No body, so no chunks and nothing in the index.
        add_article(json!({ "title": "empty" }), None, None),
        vectors_written(None),
        ranked(
            ", limit: 5",
            json!([
                { "title": "long", "sim": score([1.0, 0.0, 0.0]) },
                { "title": "half", "sim": score([1.0, 1.0, 0.0]) },
                { "title": "empty", "sim": Value::Null },
            ]),
        )
        .into(),
        // Asked for five, the index returns its four chunks, and one more index
        // read shows that the collection has no other. The scan reads the three
        // articles and scores them from those, reading no chunk again.
        explained(
            ", limit: 5",
            json!({
                "iterations": 4,
                "docFetches": 9,
                "fieldFetches": 4 * CHUNK_FIELDS + 4 * ARTICLE_FIELDS + 1,
                "indexFetches": 2,
                "vectorIndex": CHUNK_VECTOR_INDEX,
                "fallback": "ranOut",
            }),
        )
        .into(),
    ])
    .execute();
}
