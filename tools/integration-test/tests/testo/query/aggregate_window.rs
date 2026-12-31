use integration_test::actions::{AddCollection, AddDoc, Request};
use integration_test::m;
use integration_test::scenario::{captures, Common};
use integration_test::test_case::TestCase;
use serde_json::json;

fn books<R>(id: &'static str, requests: R)
where
    R: IntoIterator<Item = Request>,
{
    let mut actions = vec![AddCollection {
        sdl: "type Author { age: Int books: [Book] } type Book { price: Int rank: Int author: Author }"
            .into(),
        ..Default::default()
    }
    .into()];
    for (key, age) in [("first", 30), ("second", 40)] {
        actions.push(
            AddDoc {
                collection: "Author".into(),
                doc_map: Some(json!({ "age": age })),
                common: Common {
                    capture: captures([(key, "/docID")]),
                    ..Default::default()
                },
                ..Default::default()
            }
            .into(),
        );
    }
    actions.push(
        AddDoc {
            collection: "Book".into(),
            docs: Some(vec![
                json!({ "price": 2, "rank": 1, "author": m::r("first") }),
                json!({ "price": 5, "rank": 1, "author": m::r("first") }),
                json!({ "price": 9, "rank": 2, "author": m::r("second") }),
            ]),
            ..Default::default()
        }
        .into(),
    );
    for request in requests {
        actions.push(request.into());
    }
    TestCase {
        id,
        actions,
        ..Default::default()
    }
    .execute();
}

#[test]
#[mantra_macros::req_test("defra.query.simple.aggregate.window")]
fn collection_windows() {
    books(
        integration_test::scenario_id!(),
        [Request {
            request: r#"query {
                COUNT(Book: {offset: 1, limit: 1})
                tail: COUNT(Book: {offset: 1})
                all: COUNT(Book: {})
                groups: COUNT(Book: {groupBy: [price], limit: 1})
                SUM(Book: {field: price, order: [{price: DESC}], limit: 1})
                cheapest: SUM(Book: {field: price, order: [{price: ASC}], limit: 1})
                byRank: SUM(Book: {field: price, order: [{rank: ASC}, {price: DESC}], limit: 1})
                AVG(Book: {field: price, order: {price: DESC}, offset: 1, limit: 2})
                MIN(Book: {field: price, order: {price: DESC}, limit: 2})
                MAX(Book: {field: price, filter: {price: {_gt: 2}}, order: {price: ASC}, limit: 1})
                Book(order: {price: DESC}, offset: 2) { price }
            }"#
            .into(),
            expected_data: json!({
                "COUNT": 1, "tail": 2, "all": 3, "groups": 1, "SUM": 9, "cheapest": 2,
                "byRank": 5, "AVG": 3.5, "MIN": 5, "MAX": 5, "Book": [{"price": 2}]
            }),
            ..Default::default()
        }],
    );
}

#[test]
#[mantra_macros::req_test("defra.query.simple.aggregate.window")]
fn relation_filtered_windows() {
    books(
        integration_test::scenario_id!(),
        [Request {
            request: r#"query {
                COUNT(Book: {filter: {author: {age: {_geq: 30}}}, offset: 1, limit: 1})
                tail: COUNT(Book: {filter: {author: {age: {_geq: 30}}}, offset: 1})
                all: COUNT(Book: {filter: {author: {age: {_geq: 30}}}})
                SUM(Book: {field: price, filter: {author: {age: {_geq: 30}}}, order: [{price: DESC}], limit: 1})
                cheapest: SUM(Book: {field: price, filter: {author: {age: {_geq: 30}}}, order: [{price: ASC}], limit: 1})
                olderExcluded: SUM(Book: {field: price, filter: {author: {age: {_lt: 40}}}, order: {price: DESC}, limit: 1})
                Book(filter: {author: {age: {_geq: 30}}}, order: {price: DESC}, limit: 1) { price }
                joined: Book(filter: {author: {age: {_geq: 30}}}, order: {price: DESC}, limit: 1) {
                    price author { age }
                }
            }"#
            .into(),
            expected_data: json!({
                "COUNT": 1, "tail": 2, "all": 3, "SUM": 9, "cheapest": 2, "olderExcluded": 5,
                "Book": [{"price": 9}], "joined": [{"price": 9, "author": {"age": 40}}]
            }),
            ..Default::default()
        }],
    );
}

#[test]
#[mantra_macros::req_test("defra.query.simple.aggregate.window")]
fn window_boundaries() {
    books(
        integration_test::scenario_id!(),
        [Request {
            request: r#"query($page: Book__NumericSelector) {
                viaVariable: SUM(Book: $page)
                uncapped: SUM(Book: {field: price, order: {price: DESC}, offset: 1, limit: 0})
                COUNT(Book: {offset: 3})
                SUM(Book: {field: price, offset: 4})
                AVG(Book: {field: price, offset: 3})
                MIN(Book: {field: price, offset: 4})
                MAX(Book: {field: price, offset: 3, limit: 1})
            }"#
            .into(),
            variables: Some(json!({"page": {
                "field": "price", "order": [{"price": "ASC"}], "offset": 1, "limit": 1
            }})),
            expected_data: json!({
                "viaVariable": 5, "uncapped": 7, "COUNT": 0, "SUM": 0, "AVG": 0,
                "MIN": null, "MAX": null
            }),
            ..Default::default()
        }],
    );
}

#[test]
#[mantra_macros::req_test("defra.query.simple.aggregate.window")]
fn non_integer_page() {
    books(
        integration_test::scenario_id!(),
        [
            r#"{ COUNT(Book: {offset: "x"}) }"#,
            r#"{ COUNT(Book: {limit: "x"}) }"#,
        ]
        .map(|query| Request {
            request: query.into(),
            expected_error: Some("expected integer value".into()),
            ..Default::default()
        }),
    );
}

#[test]
#[mantra_macros::req_test("defra.query.simple.aggregate.window")]
fn invalid_windows() {
    let cases = [
        (
            "{ SUM(Book: {field: price, order: {price: ASC, rank: DESC}}) }",
            "each order argument can only define one field",
        ),
        (
            "{ SUM(Author: {field: age, order: {books: {price: ASC}}}) }",
            "Argument \"order\" has invalid value {books: {price: ASC}}.\nIn field \"books\": Unknown field.",
        ),
    ];
    books(
        integration_test::scenario_id!(),
        cases.into_iter().map(|(query, error)| Request {
            request: query.into(),
            expected_error: Some(error.into()),
            ..Default::default()
        }),
    );
}
