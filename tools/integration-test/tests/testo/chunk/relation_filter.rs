//! A chunk relation filter reads the parent's indexed field (`defra.chunk.filter.indexed_parent`).

use integration_test::actions::{AddCollection, AddDoc, Request};
use integration_test::scenario::{Common, Text};
use integration_test::test_case::TestCase;
use serde_json::json;

fn chunk_listing_filters_on_the_parent_key(id: &'static str, key_field: &str) {
    TestCase {
        id,
        actions: vec![
            AddCollection {
                sdl: format!(
                    r#"
                    type Doc {{
                        {key_field}
                        text: String @chunk(maxChars: 64, overlap: 0)
                    }}
                "#
                )
                .into(),
                ..Default::default()
            }
            .into(),
            AddDoc {
                collection: "Doc".into(),
                doc_map: Some(
                    json!({ "key": "a", "text": format!("{}{}", "a".repeat(64), "b".repeat(64)) }),
                ),
                ..Default::default()
            }
            .into(),
            AddDoc {
                collection: "Doc".into(),
                doc_map: Some(json!({ "key": "b", "text": "unrelated" })),
                ..Default::default()
            }
            .into(),
            Request {
                request: Text::from(
                    r#"query { Doc__text_chunk(filter: {source: {key: {_eq: "a"}}}) { text } }"#,
                ),
                expected_data: json!({
                    "Doc__text_chunk": [{ "text": "a".repeat(64) }, { "text": "b".repeat(64) }],
                }),
                common: Common {
                    unordered: vec!["/data/Doc__text_chunk".into()],
                    ..Default::default()
                },
                ..Default::default()
            }
            .into(),
        ],
        ..Default::default()
    }
    .execute();
}

#[test]
#[mantra_macros::req_test("defra.chunk.filter.indexed_parent")]
fn a_chunk_listing_filters_on_an_indexed_parent_field() {
    chunk_listing_filters_on_the_parent_key(integration_test::scenario_id!(), "key: String @index");
}

#[test]
#[mantra_macros::req_test("defra.chunk.filter.indexed_parent")]
fn a_chunk_listing_filters_on_an_unindexed_parent_field() {
    chunk_listing_filters_on_the_parent_key(integration_test::scenario_id!(), "key: String");
}

#[test]
#[mantra_macros::req_test("defra.chunk.filter.indexed_parent")]
fn a_chunk_listing_filters_on_a_unique_parent_field() {
    chunk_listing_filters_on_the_parent_key(
        integration_test::scenario_id!(),
        "key: String @index(unique: true)",
    );
}
