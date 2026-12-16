use integration_test::actions::{AddCollection, AddDoc, NewNode, Request};
use integration_test::m;
use integration_test::scenario::{captures, Common};
use integration_test::test_case::TestCase;
use integration_test::ClientType;
use serde_json::json;

#[test]
#[mantra_macros::req_test("defra.query.numeric.exact_comparison")]
fn adjacent_large_ints_filter_and_sort_separately() {
    // These ages round to the same f64; the names would break that false tie in reverse order.
    let lower = json!({ "Name": "Zoe", "Age": 9_007_199_254_740_992_i64 });
    let higher = json!({ "Name": "Amy", "Age": 9_007_199_254_740_993_i64 });

    TestCase {
        id: integration_test::scenario_id!(),
        actions: vec![
            NewNode {
                compiled_queries: Some(false),
                ..Default::default()
            }
            .into(),
            AddCollection {
                sdl: "type Users { Name: String Age: Int }".into(),
                ..Default::default()
            }
            .into(),
            AddDoc {
                collection: "Users".into(),
                doc_map: Some(lower.clone()),
                ..Default::default()
            }
            .into(),
            AddDoc {
                collection: "Users".into(),
                doc_map: Some(higher.clone()),
                ..Default::default()
            }
            .into(),
            Request {
                request: r#"
                    query {
                        lower: Users(filter: {Age: {_eq: 9007199254740992}}) { Name Age }
                        higher: Users(filter: {Age: {_eq: 9007199254740993}}) { Name Age }
                        gt: Users(filter: {Age: {_gt: 9007199254740992}}) { Name Age }
                        lt: Users(filter: {Age: {_lt: 9007199254740993}}) { Name Age }
                        asc: Users(order: [{Age: ASC}, {Name: ASC}]) { Name Age }
                        desc: Users(order: [{Age: DESC}, {Name: DESC}]) { Name Age }
                    }
                "#
                .into(),
                expected_data: json!({
                    "lower": [lower],
                    "higher": [higher],
                    "gt": [higher],
                    "lt": [lower],
                    "asc": [lower, higher],
                    "desc": [higher, lower],
                }),
                common: Common {
                    compare: Some(true),
                    ..Default::default()
                },
                ..Default::default()
            }
            .into(),
        ],
        // Exercise Rust's Volcano comparator. The reference Go node rejects
        // these large Int filter literals before comparing the values.
        client_types: Some(&[ClientType::InProcess, ClientType::RustHttp, ClientType::Cli]),
        ..Default::default()
    }
    .execute();
}

#[test]
#[mantra_macros::req_test("defra.query.numeric.empty_max_alias")]
fn an_empty_relation_max_is_not_zero() {
    TestCase {
        id: integration_test::scenario_id!(),
        actions: vec![
            AddCollection {
                sdl: r#"
                    type Book { rating: Float author: Author }
                    type Author { name: String published: [Book] }
                "#
                .into(),
                ..Default::default()
            }
            .into(),
            AddDoc {
                collection: "Author".into(),
                doc_map: Some(json!({ "name": "Z Empty" })),
                ..Default::default()
            }
            .into(),
            AddDoc {
                collection: "Author".into(),
                doc_map: Some(json!({ "name": "Z\nEmpty" })),
                ..Default::default()
            }
            .into(),
            AddDoc {
                collection: "Author".into(),
                doc_map: Some(json!({ "name": "A Zero" })),
                common: Common {
                    capture: captures([("zeroAuthor", "/docID")]),
                    ..Default::default()
                },
                ..Default::default()
            }
            .into(),
            AddDoc {
                collection: "Author".into(),
                doc_map: Some(json!({ "name": "B Positive" })),
                common: Common {
                    capture: captures([("positiveAuthor", "/docID")]),
                    ..Default::default()
                },
                ..Default::default()
            }
            .into(),
            AddDoc {
                collection: "Book".into(),
                doc_map: Some(json!({ "_authorID": m::r("zeroAuthor"), "rating": 0.0 })),
                ..Default::default()
            }
            .into(),
            AddDoc {
                collection: "Book".into(),
                doc_map: Some(json!({ "_authorID": m::r("positiveAuthor"), "rating": 4.9 })),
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
                        geq: Author(filter: {_alias: {maxRating: {_geq: 0}}}, order: {name: ASC}) {
                            name
                            maxRating: MAX(published: {field: rating})
                        }
                        eq: Author(filter: {_alias: {maxRating: {_eq: 0}}}) {
                            name
                            maxRating: MAX(published: {field: rating})
                        }
                        lt: Author(filter: {_alias: {maxRating: {_lt: 0}}}) {
                            name
                            maxRating: MAX(published: {field: rating})
                        }
                        ltPositive: Author(filter: {_alias: {maxRating: {_lt: 5}}}, order: {name: ASC}) {
                            name
                            maxRating: MAX(published: {field: rating})
                        }
                        leq: Author(filter: {_alias: {maxRating: {_leq: 0}}}) {
                            name
                            maxRating: MAX(published: {field: rating})
                        }
                        sorted: Author(order: [{_alias: {maxRating: ASC}}, {name: ASC}]) {
                            name
                            maxRating: MAX(published: {field: rating})
                        }
                    }
                "#
                .into(),
                expected_data: json!({
                    "Author": [{ "name": "B Positive", "maxRating": 4.9 }],
                    "geq": [
                        { "name": "A Zero", "maxRating": 0 },
                        { "name": "B Positive", "maxRating": 4.9 },
                    ],
                    "eq": [{ "name": "A Zero", "maxRating": 0 }],
                    "lt": [],
                    "ltPositive": [
                        { "name": "A Zero", "maxRating": 0 },
                        { "name": "B Positive", "maxRating": 4.9 },
                    ],
                    "leq": [{ "name": "A Zero", "maxRating": 0 }],
                    "sorted": [
                        { "name": "Z\nEmpty", "maxRating": null },
                        { "name": "Z Empty", "maxRating": null },
                        { "name": "A Zero", "maxRating": 0 },
                        { "name": "B Positive", "maxRating": 4.9 },
                    ],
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
