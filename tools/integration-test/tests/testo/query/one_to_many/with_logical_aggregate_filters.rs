use integration_test::actions::{Actions, AddCollection, AddDoc, Request};
use integration_test::m;
use integration_test::scenario::{captures, Common};
use integration_test::test_case::TestCase;
use serde_json::json;

fn sums(target: &str, cases: &[(&str, i64)]) {
    let mut actions: Vec<Actions> = vec![
        AddCollection {
            sdl: r#"
                type Author { scores: [Int!] books: [Book] }
                type Book { score: Int author: Author publisher: Publisher }
                type Publisher { rank: Int }
            "#
            .into(),
            ..Default::default()
        }
        .into(),
        AddDoc {
            collection: "Author".into(),
            doc_map: Some(json!({"scores": [1, 5]})),
            common: Common {
                capture: captures([("author", "/docID")]),
                ..Default::default()
            },
            ..Default::default()
        }
        .into(),
    ];
    for (score, rank, publisher) in [(1, 5, "high"), (5, 1, "low")] {
        actions.push(
            AddDoc {
                collection: "Publisher".into(),
                doc_map: Some(json!({"rank": rank})),
                common: Common {
                    capture: captures([(publisher, "/docID")]),
                    ..Default::default()
                },
                ..Default::default()
            }
            .into(),
        );
        actions.push(
            AddDoc {
                collection: "Book".into(),
                doc_map: Some(json!({
                    "score": score, "_authorID": m::r("author"), "_publisherID": m::r(publisher)
                })),
                ..Default::default()
            }
            .into(),
        );
    }
    for (predicate, sum) in cases {
        actions.push(
            Request {
                request: format!(
                    "query {{ Author {{ SUM({target} filter: {{{predicate}}}}}) }} }}"
                )
                .into(),
                expected_data: json!({"Author": [{"SUM": sum}]}),
                ..Default::default()
            }
            .into(),
        );
    }
    TestCase::from_actions(actions).execute();
}

const BOOKS: &str = "books: {field: score,";

#[test]
#[mantra_macros::req_test("defra.query.one_to_many.aggregate.logical-filter")]
fn child_fields() {
    sums(
        BOOKS,
        &[
            ("score: {_gt: 2}", 5),
            ("_and: [{score: {_gt: 2}}]", 5),
            ("_or: [{score: {_gt: 2}}]", 5),
            ("_and: [{score: {_gt: 9}}]", 0),
            ("publisher: {rank: {_gt: 2}}", 1),
        ],
    );
}

#[test]
#[mantra_macros::req_test("defra.query.one_to_many.aggregate.logical-filter")]
fn negated_child() {
    sums(BOOKS, &[("_not: {score: {_gt: 2}}", 1)]);
}

#[test]
#[mantra_macros::req_test("defra.query.one_to_many.aggregate.logical-filter")]
fn publisher_and() {
    sums(BOOKS, &[("publisher: {_and: [{rank: {_gt: 2}}]}", 1)]);
}

#[test]
#[mantra_macros::req_test("defra.query.one_to_many.aggregate.logical-filter")]
fn publisher_or() {
    sums(BOOKS, &[("publisher: {_or: [{rank: {_gt: 2}}]}", 1)]);
}

#[test]
#[mantra_macros::req_test("defra.query.one_to_many.aggregate.logical-filter")]
fn publisher_not() {
    sums(BOOKS, &[("publisher: {_not: {rank: {_gt: 2}}}", 5)]);
}

#[test]
#[mantra_macros::req_test("defra.query.one_to_many.aggregate.logical-filter")]
fn null_logical_operand() {
    sums(BOOKS, &[("_and: [{score: {_gt: 2}}, {_or: null}]", 5)]);
}

#[test]
#[mantra_macros::req_test("defra.query.one_to_many.aggregate.logical-filter")]
fn inline_scores() {
    sums("scores: {", &[("_gt: 2", 5), ("_and: [{_gt: 2}]", 5)]);
}

#[test]
#[mantra_macros::req_test("defra.query.one_to_many.aggregate.logical-filter")]
fn average_skips_nulls_before_paging() {
    let mut actions: Vec<Actions> = vec![
        AddCollection {
            sdl: "type Author { name: String books: [Book] }
                  type Book { position: Int score: Int author: Author publisher: Publisher }
                  type Publisher { rank: Int }"
                .into(),
            ..Default::default()
        }
        .into(),
        AddDoc {
            collection: "Author".into(),
            doc_map: Some(json!({"name": "Ada"})),
            common: Common {
                capture: captures([("author", "/docID")]),
                ..Default::default()
            },
            ..Default::default()
        }
        .into(),
        AddDoc {
            collection: "Publisher".into(),
            doc_map: Some(json!({"rank": 1})),
            common: Common {
                capture: captures([("pub", "/docID")]),
                ..Default::default()
            },
            ..Default::default()
        }
        .into(),
    ];
    for (position, score) in [(0, None), (1, Some(10)), (2, Some(20))] {
        actions.push(
            AddDoc {
                collection: "Book".into(),
                doc_map: Some(json!({
                    "position": position, "score": score,
                    "_authorID": m::r("author"), "_publisherID": m::r("pub")
                })),
                ..Default::default()
            }
            .into(),
        );
        if position == 1 {
            actions.push(
                Request {
                    request: r#"query { Author {
                        AVG(books: {field: score, filter: {publisher: {}}, order: {position: ASC}, limit: 1})
                    } }"#
                        .into(),
                    expected_data: json!({"Author": [{"AVG": 10.0}]}),
                    ..Default::default()
                }
                .into(),
            );
        }
    }
    actions.push(
        Request {
            request: r#"query { Author {
                next: AVG(books: {field: score, filter: {publisher: {}}, order: {position: ASC}, offset: 1, limit: 1})
                total: COUNT(books: {filter: {publisher: {}}})
            } }"#
                .into(),
            expected_data: json!({"Author": [{"next": 20.0, "total": 3}]}),
            ..Default::default()
        }
        .into(),
    );
    TestCase::from_actions(actions).execute();
}
