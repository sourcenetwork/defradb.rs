//! A patch cannot move or change a chunk full-text index (`defra.chunk.fts.patch`).

use integration_test::actions::{ListIndexes, PatchCollection};
use integration_test::test_case::TestCase;
use serde_json::json;

use super::fts_support::{
    add_indexed_collection, chunk_indexes, fulltext, indexed_schema, passages_matching, scoring,
};
use super::rank_support::add_article_about;
use super::support::CHUNKS;

fn refused(patch: &str, error: &str) -> PatchCollection {
    PatchCollection {
        patch: patch.into(),
        expected_error: Some(error.into()),
        ..Default::default()
    }
}

#[test]
#[mantra_macros::req_test("defra.chunk.fts.patch")]
fn a_patch_cannot_move_or_change_a_chunk_fulltext_index() {
    TestCase::from_actions(vec![
        add_indexed_collection(indexed_schema(), None),
        add_article_about("rivers", &["rivers"], None),
        refused(
            r#"[{"op":"remove","path":"/Article__body_chunk/FullTextIndexes/0"}]"#,
            "collection chunk settings cannot be mutated. Collection: Article__body_chunk, Changed: the @fulltext of a @chunk field",
        )
        .into(),
        refused(
            r#"[{"op":"replace","path":"/Article__body_chunk/FullTextIndexes/0/Language","value":"spanish"}]"#,
            "collection chunk settings cannot be mutated. Collection: Article__body_chunk, Changed: the @fulltext of a @chunk field",
        )
        .into(),
        refused(
            r#"[{"op":"add","path":"/Article/FullTextIndexes/-","value":{"FieldName":"body","Language":"english","K1":1.2,"B":0.75}}]"#,
            "a full-text index over a chunked field belongs to its chunk collection. Field: Article.body",
        )
        .into(),
        ListIndexes {
            collection: CHUNKS.into(),
            expected_data: json!({ "indexes": chunk_indexes(fulltext(1.2, 0.75, "english")) }),
            ..Default::default()
        }
        .into(),
        passages_matching("", "rivers", json!([scoring(0, "rivers", true)])),
    ])
    .execute();
}
