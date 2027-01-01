//! An aggregate over a relation reads the documents that selecting the same
//! relation returns.

use integration_test::actions::{AddCollection, AddDoc, PatchCollection, Request};
use integration_test::m;
use integration_test::scenario::{captures, Common};
use integration_test::test_case::TestCase;
use serde_json::json;

#[test]
#[mantra_macros::req_test("defra.query.aggregate.relation-join")]
fn an_aggregate_reads_its_own_relation_of_two_to_one_collection() {
    TestCase {
        id: integration_test::scenario_id!(),
        actions: vec![
            AddCollection {
                sdl: r#"
                    type Author {
                        name: String
                        wrote: [Book] @relation(name: "wrote")
                        edited: [Book] @relation(name: "edited")
                    }
                    type Book {
                        title: String
                        rating: Float
                        author: Author @primary @relation(name: "wrote")
                        editor: Author @primary @relation(name: "edited")
                    }
                "#
                .into(),
                ..Default::default()
            }
            .into(),
            AddDoc {
                collection: "Author".into(),
                doc_map: Some(json!({ "name": "Writer" })),
                common: Common {
                    capture: captures([("writer", "/docID")]),
                    ..Default::default()
                },
                ..Default::default()
            }
            .into(),
            AddDoc {
                collection: "Book".into(),
                doc_map: Some(json!({ "title": "A", "rating": 2.5, "_authorID": m::r("writer") })),
                ..Default::default()
            }
            .into(),
            Request {
                request: "query { Author { wrote { title } edited { title } } }".into(),
                expected_data: json!({ "Author": [{ "wrote": [{ "title": "A" }], "edited": [] }] }),
                ..Default::default()
            }
            .into(),
            Request {
                request: "query { Author { COUNT(wrote: {}) SUM(wrote: {field: rating}) } }".into(),
                expected_data: json!({ "Author": [{ "COUNT": 1, "SUM": 2.5 }] }),
                ..Default::default()
            }
            .into(),
            Request {
                request: "query { Author { COUNT(edited: {}) SUM(edited: {field: rating}) } }"
                    .into(),
                expected_data: json!({ "Author": [{ "COUNT": 0, "SUM": 0.0 }] }),
                ..Default::default()
            }
            .into(),
        ],
        ..Default::default()
    }
    .execute();
}

#[test]
#[mantra_macros::req_test("defra.query.aggregate.relation-join")]
fn an_aggregate_over_a_relation_answers_after_its_collection_is_patched() {
    TestCase {
        id: integration_test::scenario_id!(),
        actions: vec![
            AddCollection {
                sdl: r#"
                    type Author { name: String books: [Book] }
                    type Book { title: String rating: Float author: Author }
                "#
                .into(),
                ..Default::default()
            }
            .into(),
            AddDoc {
                collection: "Author".into(),
                doc_map: Some(json!({ "name": "Writer" })),
                common: Common {
                    capture: captures([("writer", "/docID")]),
                    ..Default::default()
                },
                ..Default::default()
            }
            .into(),
            AddDoc {
                collection: "Book".into(),
                doc_map: Some(json!({ "title": "A", "rating": 2.5, "_authorID": m::r("writer") })),
                ..Default::default()
            }
            .into(),
            PatchCollection {
                patch: r#"
                    [{ "op": "add", "path": "/Author/Fields/-", "value": { "Name": "email", "Kind": "String" } }]
                "#
                .into(),
                ..Default::default()
            }
            .into(),
            Request {
                request: "query { Author { COUNT(books: {}) SUM(books: {field: rating}) } }".into(),
                expected_data: json!({ "Author": [{ "COUNT": 1, "SUM": 2.5 }] }),
                ..Default::default()
            }
            .into(),
        ],
        ..Default::default()
    }
    .execute();
}
