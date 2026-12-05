//! MIN and MAX return an Int beyond 2^53 exactly (sourcenetwork/defradb.rs#3866).
//!
//! `9007199254740993` and `9007199254740995` round to `9007199254740992` and
//! `9007199254740996` as `f64`, so an aggregate that compares through `f64`
//! returns neither of them.

use integration_test::actions::{AddCollection, AddDoc, Request};
use integration_test::m;
use integration_test::scenario::{captures, Common};
use integration_test::test_case::TestCase;
use serde_json::{json, Value};

const LOW: i64 = 9_007_199_254_740_993;
const HIGH: i64 = 9_007_199_254_740_995;

fn users(id: &'static str, docs: &[Value], request: &str, expected: Value) -> TestCase {
    let mut actions = vec![AddCollection {
        sdl: r#"
            type Users {
                Name: String
                Age: Int
                FavouriteIntegers: [Int!]
            }
        "#
        .into(),
        ..Default::default()
    }
    .into()];
    actions.extend(docs.iter().map(|doc| {
        AddDoc {
            collection: "Users".into(),
            doc_map: Some(doc.clone()),
            ..Default::default()
        }
        .into()
    }));
    actions.push(
        Request {
            request: request.into(),
            expected_data: expected,
            common: Common {
                compare: Some(true),
                ..Default::default()
            },
            ..Default::default()
        }
        .into(),
    );
    TestCase {
        id,
        actions,
        ..Default::default()
    }
}

#[test]
#[mantra_macros::req_test("defra.query.simple.aggregate.min-max-exact-int")]
fn query_simple_with_min_and_max_of_large_scalar_int_succeeds() {
    users(
        integration_test::scenario_id!(),
        &[json!({ "Age": LOW })],
        "query { Users { Age MIN(Age: {}) MAX(Age: {}) } }",
        json!({ "Users": [{ "Age": LOW, "MIN": LOW, "MAX": LOW }] }),
    )
    .execute();
}

#[test]
#[mantra_macros::req_test("defra.query.simple.aggregate.min-max-exact-int")]
fn query_simple_with_top_level_min_and_max_of_large_int_succeeds() {
    users(
        integration_test::scenario_id!(),
        &[
            json!({ "Name": "John", "Age": LOW }),
            json!({ "Name": "Bob", "Age": HIGH }),
        ],
        "query { MIN(Users: {field: Age}) MAX(Users: {field: Age}) }",
        json!({ "MIN": LOW, "MAX": HIGH }),
    )
    .execute();
}

#[test]
#[mantra_macros::req_test("defra.query.simple.aggregate.min-max-exact-int")]
fn query_simple_with_filtered_min_and_max_of_large_int_succeeds() {
    users(
        integration_test::scenario_id!(),
        &[
            json!({ "Name": "John", "Age": LOW }),
            json!({ "Name": "Bob", "Age": HIGH }),
            json!({ "Name": "Alice", "Age": 1 }),
        ],
        r#"query {
                MIN(Users: {field: Age, filter: {Age: {_gt: 1}}})
                MAX(Users: {field: Age, filter: {Age: {_gt: 1}}})
            }"#,
        json!({ "MIN": LOW, "MAX": HIGH }),
    )
    .execute();
}

#[test]
#[mantra_macros::req_test("defra.query.simple.aggregate.min-max-exact-int")]
fn query_simple_with_group_min_and_max_of_large_int_succeeds() {
    users(
        integration_test::scenario_id!(),
        &[
            json!({ "Name": "John", "Age": LOW }),
            json!({ "Name": "John", "Age": HIGH }),
        ],
        r#"query {
                Users(groupBy: [Name]) {
                    Name
                    MIN(GROUP: {field: Age})
                    MAX(GROUP: {field: Age})
                }
            }"#,
        json!({ "Users": [{ "Name": "John", "MIN": LOW, "MAX": HIGH }] }),
    )
    .execute();
}

#[test]
#[mantra_macros::req_test("defra.query.simple.aggregate.min-max-exact-int")]
fn query_inline_int_array_with_min_and_max_of_large_int_succeeds() {
    users(
        integration_test::scenario_id!(),
        &[json!({ "Name": "John", "FavouriteIntegers": [HIGH, LOW] })],
        r#"query {
                Users {
                    Name
                    MIN(FavouriteIntegers: {})
                    MAX(FavouriteIntegers: {})
                }
            }"#,
        json!({ "Users": [{ "Name": "John", "MIN": LOW, "MAX": HIGH }] }),
    )
    .execute();
}

#[test]
#[mantra_macros::req_test("defra.query.simple.aggregate.min-max-exact-int")]
fn query_one_to_many_with_min_and_max_of_large_int_succeeds() {
    TestCase {
        id: integration_test::scenario_id!(),
        actions: vec![
            AddCollection {
                sdl: r#"
                    type Book {
                        name: String
                        pages: Int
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
                doc_map: Some(json!({ "name": "John Grisham" })),
                common: Common {
                    capture: captures([("author", "/docID")]),
                    ..Default::default()
                },
                ..Default::default()
            }
            .into(),
            AddDoc {
                collection: "Book".into(),
                doc_map: Some(
                    json!({ "_authorID": m::r("author"), "name": "Painted House", "pages": LOW }),
                ),
                ..Default::default()
            }
            .into(),
            AddDoc {
                collection: "Book".into(),
                doc_map: Some(
                    json!({ "_authorID": m::r("author"), "name": "A Time for Mercy", "pages": HIGH }),
                ),
                ..Default::default()
            }
            .into(),
            Request {
                request: r#"
                    query {
                        Author {
                            name
                            MIN(published: {field: pages})
                            MAX(published: {field: pages})
                        }
                    }
                "#
                .into(),
                expected_data: json!({
                    "Author": [{ "name": "John Grisham", "MIN": LOW, "MAX": HIGH }]
                }),
                common: Common {
                    compare: Some(true),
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
