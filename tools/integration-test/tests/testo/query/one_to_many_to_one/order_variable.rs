use integration_test::actions::{AddCollection, AddDoc, Request};
use integration_test::m;
use integration_test::scenario::{captures, Common};
use integration_test::test_case::TestCase;
use serde_json::json;

#[test]
#[mantra_macros::req_test("go.query.one_to_many_to_one.order")]
fn a_null_order_item_keeps_the_following_rating() {
    let mut actions = vec![AddCollection {
        sdl: "type Book { rating: Int }".into(),
        ..Default::default()
    }
    .into()];
    for rating in [5, 1, 6] {
        actions.push(
            AddDoc {
                collection: "Book".into(),
                doc_map: Some(json!({"rating": rating})),
                ..Default::default()
            }
            .into(),
        );
    }
    actions.push(
        Request {
            request: "query($o: [BookOrderArg]) { Book(order: $o) { rating } }".into(),
            variables: Some(json!({"o":[null, {"rating":"ASC"}]})),
            expected_data: json!({"Book":[{"rating":1}, {"rating":5}, {"rating":6}]}),
            ..Default::default()
        }
        .into(),
    );
    TestCase::from_actions(actions).execute();
}

#[test]
#[mantra_macros::req_test("go.query.one_to_many_to_one.order")]
fn nested_order_variable_matches_literal() {
    let mut actions = vec![AddCollection {
        sdl: "type Publisher { yearOpened: Int books: [Book] } type Book { rating: Int publisher: Publisher }".into(),
        ..Default::default()
    }.into()];
    for (publisher, year) in [("old", 2000), ("new", 2020)] {
        actions.push(
            AddDoc {
                collection: "Publisher".into(),
                doc_map: Some(json!({"yearOpened": year})),
                common: Common {
                    capture: captures([(publisher, "/docID")]),
                    ..Default::default()
                },
                ..Default::default()
            }
            .into(),
        );
    }
    for (publisher, rating) in [("old", 1), ("new", 6), ("new", 5)] {
        actions.push(
            AddDoc {
                collection: "Book".into(),
                doc_map: Some(json!({"rating": rating, "_publisherID": m::r(publisher)})),
                ..Default::default()
            }
            .into(),
        );
    }
    for (direction, first) in [("DESC", 5), ("ASC", 1)] {
        actions.push(Request {
            request: format!("{{ Book(order: [{{publisher: {{yearOpened: {direction}}}}}, {{rating: ASC}}], limit: 1) {{ rating }} }}").into(),
            expected_data: json!({"Book":[{"rating":first}]}),
            ..Default::default()
        }.into());
        actions.push(
            Request {
                request: "query($o: [BookOrderArg]) { Book(order: $o, limit: 1) { rating } }"
                    .into(),
                variables: Some(
                    json!({"o":[{"publisher":{"yearOpened":direction}}, {"rating":"ASC"}]}),
                ),
                expected_data: json!({"Book":[{"rating":first}]}),
                ..Default::default()
            }
            .into(),
        );
    }
    TestCase {
        id: integration_test::scenario_id!(),
        actions,
        ..Default::default()
    }
    .execute();
}
