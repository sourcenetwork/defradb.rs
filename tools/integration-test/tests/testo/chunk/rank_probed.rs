//! An index that searches only some of its chunks can come up short while the
//! rest hold a better article (`defra.chunk.rank.probed`).

use integration_test::actions::AddCollection;
use integration_test::test_case::TestCase;
use serde_json::{json, Value};

use super::embed_support::{article_schema, model_embedded};
use super::rank_support::{
    add_article, add_article_about, explained, ranked, score, ARTICLE_FIELDS, CHUNK_FIELDS,
    CHUNK_VECTOR_INDEX,
};

/// Two lists train once the index holds 78 vectors.
const PARAGRAPHS: usize = 40;

#[test]
#[mantra_macros::req_test("defra.chunk.rank.probed")]
fn an_article_whose_chunks_sit_in_an_unprobed_list_keeps_its_score() {
    let rivers = vec!["rivers"; PARAGRAPHS];
    let mut music = vec!["music"; PARAGRAPHS];
    // The best chunk of the article sits with the music it is mostly about.
    music.push("music, music and rivers");
    TestCase::from_actions(vec![
        model_embedded(&[]),
        AddCollection {
            sdl: article_schema(
                None,
                "dimensions: 3, ivfflat: {metric: COSINE, nlist: 2, nprobe: 1}",
                "",
                "",
            ),
            ..Default::default()
        }
        .into(),
        add_article_about("rivers", &rivers, None),
        add_article_about("music", &music, None),
        add_article(json!({ "title": "empty" }), None, None),
        ranked(
            ", limit: 2",
            json!([
                { "title": "rivers", "sim": score([1.0, 0.0, 0.0]) },
                { "title": "music", "sim": score([1.0, 0.0, 2.0]) },
            ]),
        )
        .into(),
        ranked(
            ", limit: 5",
            json!([
                { "title": "rivers", "sim": score([1.0, 0.0, 0.0]) },
                { "title": "music", "sim": score([1.0, 0.0, 2.0]) },
                { "title": "empty", "sim": Value::Null },
            ]),
        )
        .into(),
        // Scoped searches list the chunks of the articles they already found.
        // Those source-index lookups and the final rest lookup bring the scan to
        // four index fetches; the fallback reads the 41 chunks the index missed.
        explained(
            ", limit: 5",
            json!({
                "iterations": 4,
                "docFetches": 40 + 1 + 3 + 41,
                "fieldFetches": (40 + 41) * CHUNK_FIELDS + 3 * ARTICLE_FIELDS + 1,
                "indexFetches": 4,
                "vectorIndex": CHUNK_VECTOR_INDEX,
                "fallback": "nothingNew",
            }),
        )
        .into(),
    ])
    .execute();
}
