//! The `@fulltext` a chunked field is given indexes the chunks' `text`, not the
//! parent field (`defra.chunk.fts.declare`).

use integration_test::actions::{AddDoc, ListIndexes, Request};
use integration_test::m;
use integration_test::scenario::{Common, Text};
use integration_test::test_case::TestCase;
use serde_json::json;

use super::fts_support::{
    add_indexed_collection, chunk_indexes, fulltext, indexed_schema, indexes_with_fulltext,
    schema_with,
};
use super::support::CHUNKS;

#[test]
#[mantra_macros::req_test("defra.chunk.fts.declare")]
fn the_chunk_collection_lists_the_fulltext_and_the_parent_does_not() {
    TestCase::from_actions(vec![
        add_indexed_collection(indexed_schema(), None),
        ListIndexes {
            collection: CHUNKS.into(),
            expected_data: json!({ "indexes": chunk_indexes(fulltext(1.2, 0.75, "english")) }),
            ..Default::default()
        }
        .into(),
        ListIndexes {
            collection: "Article".into(),
            expected_data: json!({ "indexes": m::unordered(json!([])) }),
            ..Default::default()
        }
        .into(),
    ])
    .execute();
}

#[test]
#[mantra_macros::req_test("defra.chunk.fts.declare")]
fn the_fulltext_arguments_reach_the_chunk_index() {
    TestCase::from_actions(vec![
        add_indexed_collection(
            schema_with(r#"(language: "spanish", k1: 1.5, b: 0.5)"#, ""),
            None,
        ),
        ListIndexes {
            collection: CHUNKS.into(),
            expected_data: json!({ "indexes": chunk_indexes(fulltext(1.5, 0.5, "spanish")) }),
            ..Default::default()
        }
        .into(),
    ])
    .execute();
}

#[test]
#[mantra_macros::req_test("defra.chunk.fts.declare")]
fn a_fulltext_on_a_field_that_is_not_chunked_stays_on_the_parent() {
    TestCase::from_actions(vec![
        add_indexed_collection(
            schema_with("", "type Note { title: String @fulltext }"),
            None,
        ),
        AddDoc {
            collection: "Note".into(),
            doc_map: Some(json!({ "title": "rivers" })),
            ..Default::default()
        }
        .into(),
        Request {
            request: r#"query { Note { title score: BM25(query: "rivers", fields: ["title"]) } }"#
                .into(),
            expected_data: json!({ "Note": [{ "title": "rivers", "score": m::positive() }] }),
            common: Common {
                unordered_documents: vec!["/data/Note".into()],
                ..Default::default()
            },
            ..Default::default()
        }
        .into(),
    ])
    .execute();
}

/// `Article` with two chunked fields, each with its own `@fulltext` arguments.
fn two_chunked_schema() -> Text {
    Text::from(
        r#"type Article {
            body: String @chunk(maxChars: 64) @fulltext(language: "spanish", k1: 1.5, b: 0.5)
            summary: String @chunk(maxChars: 64) @fulltext(k1: 1.9, b: 0.25)
        }"#,
    )
}

#[test]
#[mantra_macros::req_test("defra.chunk.fts.declare")]
fn two_chunked_fields_each_list_their_own_fulltext() {
    TestCase::from_actions(vec![
        add_indexed_collection(two_chunked_schema(), None),
        ListIndexes {
            collection: CHUNKS.into(),
            expected_data: json!({ "indexes": chunk_indexes(fulltext(1.5, 0.5, "spanish")) }),
            ..Default::default()
        }
        .into(),
        ListIndexes {
            collection: "Article__summary_chunk".into(),
            expected_data: json!({ "indexes": indexes_with_fulltext(
                "Article__summary_chunk",
                fulltext(1.9, 0.25, "english"),
            ) }),
            ..Default::default()
        }
        .into(),
    ])
    .execute();
}
