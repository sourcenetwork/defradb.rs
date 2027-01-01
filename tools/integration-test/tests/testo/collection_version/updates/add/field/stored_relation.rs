use integration_test::actions::{AddCollection, AddDoc, PatchCollection, Request, UpdateDoc};
use integration_test::m;
use integration_test::scenario::{captures, Common, Text};
use integration_test::test_case::TestCase;
use serde_json::{json, Value};

fn add_doc(collection: &str, capture: &str, fields: Value) -> AddDoc {
    AddDoc {
        collection: collection.into(),
        doc_map: Some(fields),
        common: Common {
            capture: captures([(capture, "/docID")]),
            ..Default::default()
        },
        ..Default::default()
    }
}

fn expect_links(rating: Option<Value>, with_new_book: bool) -> Request {
    let mut books = vec![json!({
        "_docID": m::r("book"),
        "name": "A1",
        "_authorID": m::r("alice"),
        "author": { "_docID": m::r("alice") },
    })];
    let mut authors = vec![
        json!({ "_docID": m::r("alice"), "name": "Alice", "books": [{ "_docID": m::r("book") }] }),
        json!({ "_docID": m::r("bob"), "name": "Bob", "books": [] }),
    ];
    let field = if let Some(value) = rating {
        books[0]["rating"] = value;
        "rating"
    } else {
        ""
    };
    if with_new_book {
        books.push(json!({
            "_docID": m::r("new_book"), "name": "C1", "rating": 4,
            "_authorID": m::r("carol"), "author": { "_docID": m::r("carol") },
        }));
        authors.push(json!({
            "_docID": m::r("carol"), "name": "Carol", "books": [{ "_docID": m::r("new_book") }],
        }));
    }
    Request {
        request: format!(
            "query {{
                Book(order: {{name: ASC}}) {{ _docID name _authorID author {{ _docID }} {field} }}
                Author(order: {{name: ASC}}) {{ _docID name books {{ _docID }} }}
            }}"
        )
        .into(),
        expected_data: json!({ "Book": books, "Author": authors }),
        ..Default::default()
    }
}

#[test]
#[mantra_macros::req_test(
    "go.collection_version.patch.add_field.basic",
    "go.collection_version.patch.add_field.existing_docs"
)]
fn adding_and_setting_rating_preserves_both_directions() {
    TestCase {
        id: integration_test::scenario_id!(),
        actions: vec![
            AddCollection {
                sdl: "type Book { name: String author: Author }
                      type Author { name: String books: [Book] }"
                    .into(),
                ..Default::default()
            }
            .into(),
            add_doc("Author", "alice", json!({ "name": "Alice" })).into(),
            add_doc("Author", "bob", json!({ "name": "Bob" })).into(),
            add_doc(
                "Book",
                "book",
                json!({ "name": "A1", "_authorID": m::r("alice") }),
            )
            .into(),
            expect_links(None, false).into(),
            PatchCollection {
                patch:
                    r#"[{"op":"add","path":"/Book/Fields/-","value":{"Name":"rating","Kind":4}}]"#
                        .into(),
                ..Default::default()
            }
            .into(),
            expect_links(Some(Value::Null), false).into(),
            UpdateDoc {
                collection: "Book".into(),
                doc_id: Text::reference("book"),
                doc_map: json!({ "rating": 5 }),
                expected_data: json!({}),
                ..Default::default()
            }
            .into(),
            expect_links(Some(json!(5)), false).into(),
            add_doc("Author", "carol", json!({ "name": "Carol" })).into(),
            add_doc(
                "Book",
                "new_book",
                json!({ "name": "C1", "_authorID": m::r("carol"), "rating": 4 }),
            )
            .into(),
            expect_links(Some(json!(5)), true).into(),
        ],
        ..Default::default()
    }
    .execute();
}
