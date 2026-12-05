//! Secondary relation IDs in filters on a one-to-many child selection.

use integration_test::actions::{Actions, AddCollection, AddDoc, Request};
use integration_test::m;
use integration_test::scenario::{captures, Common};
use integration_test::test_case::TestCase;
use serde_json::json;

fn add_doc(collection: &str, doc_map: serde_json::Value, capture: Option<&str>) -> Actions {
    AddDoc {
        collection: collection.into(),
        doc_map: Some(doc_map),
        common: Common {
            capture: capture.map_or_else(Default::default, |name| captures([(name, "/docID")])),
            ..Default::default()
        },
        ..Default::default()
    }
    .into()
}

#[test]
#[mantra_macros::req_test("defra.query.one_to_one.nested_relation_id")]
fn one_to_many_child_filter_resolves_secondary_relation_ids() {
    TestCase::from_actions(vec![
        AddCollection {
            sdl: "type Author { name: String books: [Book] } \
                  type Book { title: String author: Author publisher: Publisher } \
                  type Publisher { book: Book @primary }"
                .into(),
            ..Default::default()
        }
        .into(),
        add_doc("Author", json!({"name": "A"}), Some("author")),
        add_doc(
            "Book",
            json!({"title": "A", "_authorID": m::r("author")}),
            Some("bookA"),
        ),
        add_doc(
            "Book",
            json!({"title": "B", "_authorID": m::r("author")}),
            Some("bookB"),
        ),
        add_doc("Publisher", json!({"_bookID": m::r("bookA")}), None),
        add_doc("Publisher", json!({"_bookID": m::r("bookB")}), None),
        Request {
            request: r#"query { Author { name books(
                filter: {_or: [
                    {_not: {_publisherID: {_eq: null}}},
                    {title: {_eq: "B"}}
                ]},
                order: {title: ASC}
            ) { title } } }"#
                .into(),
            expected_data: json!({"Author": [{
                "name": "A",
                "books": [{"title": "A"}, {"title": "B"}],
            }]}),
            ..Default::default()
        }
        .into(),
    ])
    .execute();
}
