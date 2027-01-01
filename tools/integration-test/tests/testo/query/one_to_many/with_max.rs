//! Generated from the conformance scenarios of tests/integration/query/one_to_many/with_max_test.go at defradb 137dc624052b.
//! License: AGPL-3.0-only OR LicenseRef-BSL-tests. Copyright 2026 Democratized Data Foundation.

use integration_test::actions::{AddCollection, AddDoc, Request};
use integration_test::m;
use integration_test::scenario::{captures, Common};
use integration_test::test_case::TestCase;
use serde_json::json;

#[test]
#[mantra_macros::req_test("go.query.one_to_many.aggregate.alias")]
fn query_one_to_many_with_max_alias_filter_should_match_all() {
    TestCase {
        id: integration_test::scenario_id!(),
        actions: vec![
            AddCollection {
                sdl: r#"
                    type Book {
                        name: String
                        rating: Float
                        author: Author
                    }

                    type Author {
                        name: String
                        age: Int
                        verified: Boolean
                        published: [Book]
                    }
                "#.into(),
                ..Default::default()
            }
            .into(),
            AddDoc {
                collection: "Author".into(),
                doc_map: Some(json!({ "name": "John Grisham", "age": 65, "verified": true })),
                common: Common { capture: captures([("doc1_0", "/docID")]), ..Default::default() },
                ..Default::default()
            }
            .into(),
            AddDoc {
                collection: "Author".into(),
                doc_map: Some(json!({ "name": "Cornelia Funke", "age": 62, "verified": false })),
                common: Common { capture: captures([("doc1_1", "/docID")]), ..Default::default() },
                ..Default::default()
            }
            .into(),
            AddDoc {
                collection: "Book".into(),
                doc_map: Some(json!({ "_authorID": m::r("doc1_0"), "name": "Painted House", "rating": 4.9 })),
                common: Common { capture: captures([("doc0_0", "/docID")]), ..Default::default() },
                ..Default::default()
            }
            .into(),
            AddDoc {
                collection: "Book".into(),
                doc_map: Some(json!({ "_authorID": m::r("doc1_0"), "name": "A Time for Mercy", "rating": 4.5 })),
                common: Common { capture: captures([("doc0_1", "/docID")]), ..Default::default() },
                ..Default::default()
            }
            .into(),
            AddDoc {
                collection: "Book".into(),
                doc_map: Some(json!({ "_authorID": m::r("doc1_1"), "name": "Theif Lord", "rating": 4.8 })),
                common: Common { capture: captures([("doc0_2", "/docID")]), ..Default::default() },
                ..Default::default()
            }
            .into(),
            Request {
                request: r#"
                    query {
                                        Author(filter: {_alias: {maxRating: {_gt: 0}}}) {
                                            name
                                            maxRating: MAX(published: {field: rating})
                                        }
                                    }
                "#.into(),
                expected_data: json!({
                    "Author": [
                        { "maxRating": 4.9, "name": "John Grisham" },
                        { "maxRating": 4.8, "name": "Cornelia Funke" },
                    ],
                }),
                common: Common { compare: Some(true), unordered_documents: vec!["/data/Author".into()], ..Default::default() },
                ..Default::default()
            }
            .into(),
        ],
        ..Default::default()
    }
    .execute();
}

#[test]
#[mantra_macros::req_test("go.query.one_to_many.aggregate.alias")]
fn query_one_to_many_with_max_alias_filter_should_match_one() {
    TestCase {
        id: integration_test::scenario_id!(),
        actions: vec![
            AddCollection {
                sdl: r#"
                    type Book {
                        name: String
                        rating: Float
                        author: Author
                    }

                    type Author {
                        name: String
                        age: Int
                        verified: Boolean
                        published: [Book]
                    }
                "#.into(),
                ..Default::default()
            }
            .into(),
            AddDoc {
                collection: "Author".into(),
                doc_map: Some(json!({ "name": "John Grisham", "age": 65, "verified": true })),
                common: Common { capture: captures([("doc1_0", "/docID")]), ..Default::default() },
                ..Default::default()
            }
            .into(),
            AddDoc {
                collection: "Author".into(),
                doc_map: Some(json!({ "name": "Cornelia Funke", "age": 62, "verified": false })),
                common: Common { capture: captures([("doc1_1", "/docID")]), ..Default::default() },
                ..Default::default()
            }
            .into(),
            AddDoc {
                collection: "Book".into(),
                doc_map: Some(json!({ "_authorID": m::r("doc1_0"), "name": "Painted House", "rating": 4.9 })),
                common: Common { capture: captures([("doc0_0", "/docID")]), ..Default::default() },
                ..Default::default()
            }
            .into(),
            AddDoc {
                collection: "Book".into(),
                doc_map: Some(json!({ "_authorID": m::r("doc1_0"), "name": "A Time for Mercy", "rating": 4.5 })),
                common: Common { capture: captures([("doc0_1", "/docID")]), ..Default::default() },
                ..Default::default()
            }
            .into(),
            AddDoc {
                collection: "Book".into(),
                doc_map: Some(json!({ "_authorID": m::r("doc1_1"), "name": "Theif Lord", "rating": 4.8 })),
                common: Common { capture: captures([("doc0_2", "/docID")]), ..Default::default() },
                ..Default::default()
            }
            .into(),
            Request {
                request: r#"
                    query {
                                        Author(filter: {_alias: {maxRating: {_gt: 4.8}}}) {
                                            name
                                            maxRating: MAX(published: {field: rating})
                                        }
                                    }
                "#.into(),
                expected_data: json!({ "Author": [{ "maxRating": 4.9, "name": "John Grisham" }] }),
                common: Common { compare: Some(true), ..Default::default() },
                ..Default::default()
            }
            .into(),
        ],
        ..Default::default()
    }
    .execute();
}

#[test]
#[mantra_macros::req_test("go.query.one_to_many.aggregate.alias")]
fn query_one_to_many_with_max_alias_in_filter_matches_number_and_skips_empty_relation() {
    TestCase {
        id: integration_test::scenario_id!(),
        actions: vec![
            AddCollection {
                sdl: r#"
                    type Book {
                        name: String
                        rating: Float
                        author: Author
                    }

                    type Author {
                        name: String
                        published: [Book]
                    }
                "#
                .into(),
                ..Default::default()
            }
            .into(),
            AddDoc {
                collection: "Author".into(),
                doc_map: Some(json!({ "name": "Match" })),
                common: Common {
                    capture: captures([("author_match", "/docID")]),
                    ..Default::default()
                },
                ..Default::default()
            }
            .into(),
            AddDoc {
                collection: "Author".into(),
                doc_map: Some(json!({ "name": "Nonmatch" })),
                common: Common {
                    capture: captures([("author_nonmatch", "/docID")]),
                    ..Default::default()
                },
                ..Default::default()
            }
            .into(),
            AddDoc {
                collection: "Author".into(),
                doc_map: Some(json!({ "name": "Empty" })),
                ..Default::default()
            }
            .into(),
            AddDoc {
                collection: "Book".into(),
                doc_map: Some(json!({ "_authorID": m::r("author_match"), "rating": 4.9 })),
                ..Default::default()
            }
            .into(),
            AddDoc {
                collection: "Book".into(),
                doc_map: Some(json!({ "_authorID": m::r("author_nonmatch"), "rating": 4.8 })),
                ..Default::default()
            }
            .into(),
            Request {
                request: r#"
                    query {
                        Author(filter: {_alias: {maxRating: {_in: [4.9, 5.0]}}}) {
                            name
                            maxRating: MAX(published: {field: rating})
                        }
                    }
                "#
                .into(),
                expected_data: json!({
                    "Author": [{ "maxRating": 4.9, "name": "Match" }],
                }),
                common: Common {
                    compare: Some(true),
                    ..Default::default()
                },
                ..Default::default()
            }
            .into(),
            Request {
                request: "query { Author(filter: {_alias: {maxRating: {_nin: [4.8]}}}, order: {name: ASC}) { name maxRating: MAX(published: {field: rating}) } }".into(),
                expected_data: json!({"Author": [
                    {"name": "Empty", "maxRating": null},
                    {"name": "Match", "maxRating": 4.9}
                ]}),
                ..Default::default()
            }.into(),
            Request {
                request: r#"query { Author(filter: {_alias: {maxRating: {_gt: "high"}}}) { name maxRating: MAX(published: {field: rating}) } }"#.into(),
                expected_error: Some("unexpected type. Property: condition".into()),
                ..Default::default()
            }.into(),
            Request {
                request: "query { Author(filter: {_alias: {maxRating: {_in: [null]}}}) { name maxRating: MAX(published: {field: rating}) } }".into(),
                expected_data: json!({"Author": [{"name": "Empty", "maxRating": null}]}),
                ..Default::default()
            }.into(),
            AddDoc {
                collection: "Book".into(),
                doc_map: Some(json!({"_authorID": m::r("author_nonmatch"), "rating": 5.0})),
                ..Default::default()
            }.into(),
            Request {
                request: "query { Author(filter: {_alias: {maxRating: {_in: [5]}}}) { name maxRating: MAX(published: {field: rating}) } }".into(),
                expected_data: json!({"Author": [{"name": "Nonmatch", "maxRating": 5.0}]}),
                ..Default::default()
            }.into(),
        ],
        ..Default::default()
    }
    .execute();
}

#[test]
#[mantra_macros::req_test("defra.query.one_to_many.aggregate.alias-checks")]
fn a_malformed_max_alias_filter_is_refused_with_and_without_rows() {
    TestCase {
        id: integration_test::scenario_id!(),
        actions: vec![
            AddCollection {
                sdl: r#"
                    type Book {
                        name: String
                        rating: Float
                        author: Author
                    }

                    type Author {
                        name: String
                        published: [Book]
                    }
                "#
                .into(),
                ..Default::default()
            }
            .into(),
            Request {
                request: "query { Author(filter: {_alias: {maxRating: {_in: 5}}}) { maxRating: MAX(published: {field: rating}) } }".into(),
                expected_error: Some("_in requires array".into()),
                ..Default::default()
            }.into(),
            Request {
                request: "query { Author(filter: {_alias: {maxRating: {_and: []}}}) { maxRating: MAX(published: {field: rating}) } }".into(),
                expected_error: Some("logical operator not allowed in aggregate alias condition".into()),
                ..Default::default()
            }.into(),
            Request {
                request: "query { Author(filter: {_alias: {maxRating: 4.9}}) { name maxRating: MAX(published: {field: rating}) } }".into(),
                expected_error: Some("alias field condition must be object".into()),
                ..Default::default()
            }.into(),
            Request {
                request: "query { Author(filter: {_alias: {maxRating: {_bogus: 5}}}) { name maxRating: MAX(published: {field: rating}) } }".into(),
                expected_error: Some("unknown operator. Operator: _bogus".into()),
                ..Default::default()
            }.into(),
            Request {
                request: "query { Author(filter: {_alias: {maxRating: {_gt: 0}, name: {_in: 5}}}) { name maxRating: MAX(published: {field: rating}) } }".into(),
                expected_error: Some("_in requires array".into()),
                ..Default::default()
            }.into(),
            Request {
                request: "query { Author(filter: {_alias: {maxRating: {_gt: 0}, name: {_and: []}}}) { name maxRating: MAX(published: {field: rating}) } }".into(),
                expected_error: Some("logical operator not allowed in aggregate alias condition".into()),
                ..Default::default()
            }.into(),
            Request {
                request: "query { Author(filter: {_alias: {maxRating: {_gt: 0}, _and: []}}) { name maxRating: MAX(published: {field: rating}) } }".into(),
                expected_error: Some("logical operator not allowed in aggregate alias condition".into()),
                ..Default::default()
            }.into(),
            AddDoc {
                collection: "Author".into(),
                doc_map: Some(json!({ "name": "Match" })),
                common: Common {
                    capture: captures([("author", "/docID")]),
                    ..Default::default()
                },
                ..Default::default()
            }
            .into(),
            AddDoc {
                collection: "Book".into(),
                doc_map: Some(json!({ "_authorID": m::r("author"), "rating": 4.9 })),
                ..Default::default()
            }
            .into(),
            Request {
                request: "query { Author(filter: {_alias: {maxRating: {_in: 4.9}}}) { name maxRating: MAX(published: {field: rating}) } }".into(),
                expected_error: Some("_in requires array".into()),
                ..Default::default()
            }.into(),
            Request {
                request: "query { Author(filter: {_alias: {maxRating: {_nin: 4.9}}}) { name maxRating: MAX(published: {field: rating}) } }".into(),
                expected_error: Some("_nin requires array".into()),
                ..Default::default()
            }.into(),
            Request {
                request: "query { Author(filter: {_alias: {maxRating: 4.9}}) { name maxRating: MAX(published: {field: rating}) } }".into(),
                expected_error: Some("alias field condition must be object".into()),
                ..Default::default()
            }.into(),
            Request {
                request: "query { Author(filter: {_alias: {maxRating: {_bogus: 5}}}) { name maxRating: MAX(published: {field: rating}) } }".into(),
                expected_error: Some("unknown operator. Operator: _bogus".into()),
                ..Default::default()
            }.into(),
            Request {
                request: "query { Author(filter: {_alias: {maxRating: {_gt: 0}, name: {_in: 5}}}) { name maxRating: MAX(published: {field: rating}) } }".into(),
                expected_error: Some("_in requires array".into()),
                ..Default::default()
            }.into(),
            Request {
                request: "query { Author(filter: {_alias: {maxRating: {_gt: 0}, name: {_and: []}}}) { name maxRating: MAX(published: {field: rating}) } }".into(),
                expected_error: Some("logical operator not allowed in aggregate alias condition".into()),
                ..Default::default()
            }.into(),
            Request {
                request: "query { Author(filter: {_alias: {maxRating: {_gt: 0}, _and: []}}) { name maxRating: MAX(published: {field: rating}) } }".into(),
                expected_error: Some("logical operator not allowed in aggregate alias condition".into()),
                ..Default::default()
            }.into(),
        ],
        ..Default::default()
    }
    .execute();
}
