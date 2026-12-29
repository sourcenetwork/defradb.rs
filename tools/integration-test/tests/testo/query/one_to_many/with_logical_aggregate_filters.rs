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
