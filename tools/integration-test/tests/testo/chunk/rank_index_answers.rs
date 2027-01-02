//! A routed query scores an article from the chunks the index returned and
//! reads none of its other chunks (`defra.chunk.rank.index_answers`).

use integration_test::actions::AddCollection;
use integration_test::test_case::TestCase;
use serde_json::json;

use super::embed_support::{article_schema, model_embedded, vectors_written};
use super::rank_support::{
    add_article_about, explained, ranked, score, ARTICLE_FIELDS, CHUNK_FIELDS, CHUNK_VECTOR_INDEX,
};

/// The music paragraphs after the long article's one about rivers.
const MUSIC_PARAGRAPHS: usize = 40;

#[test]
#[mantra_macros::req_test("defra.chunk.rank.index_answers")]
fn a_routed_article_reads_only_the_chunks_the_index_returned() {
    let topics: Vec<&str> = std::iter::once("rivers")
        .chain(std::iter::repeat_n("music", MUSIC_PARAGRAPHS))
        .collect();
    TestCase::from_actions(vec![
        model_embedded(&[]),
        // An exact index: HNSW can lose the one rivers chunk among 40 equal music vectors.
        AddCollection {
            sdl: article_schema(None, "dimensions: 3, flat: {metric: COSINE}", "", ""),
            ..Default::default()
        }
        .into(),
        add_article_about("long", &topics, None),
        add_article_about("half", &["rivers and engines"], None),
        vectors_written(None),
        ranked(
            ", limit: 1",
            json!([{ "title": "long", "sim": score([1.0, 0.0, 0.0]) }]),
        )
        .into(),
        // One index read returns the rivers chunk; it and its article are the only documents read.
        explained(
            ", limit: 1",
            json!({
                "iterations": 2,
                "docFetches": 2,
                "fieldFetches": CHUNK_FIELDS + ARTICLE_FIELDS,
                "indexFetches": 1,
                "vectorIndex": CHUNK_VECTOR_INDEX,
            }),
        )
        .into(),
    ])
    .execute();
}
