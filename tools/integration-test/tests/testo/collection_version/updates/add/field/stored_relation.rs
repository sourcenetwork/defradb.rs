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

fn expect_links(rating: Option<Value>) -> Request {
    let mut expected_data = json!({
        "Book": [{
            "_docID": m::r("book"),
            "_authorID": m::r("alice"),
            "author": { "_docID": m::r("alice") },
        }],
        "Author": [
            { "_docID": m::r("alice"), "books": [{ "_docID": m::r("book") }] },
            { "_docID": m::r("bob"), "books": [] },
        ],
    });
    let field = if let Some(value) = rating {
        expected_data["Book"][0]["rating"] = value;
        "rating"
    } else {
        ""
    };
    Request {
        request: format!(
            "query {{
                Book {{ _docID _authorID author {{ _docID }} {field} }}
                Author(order: {{name: ASC}}) {{ _docID books {{ _docID }} }}
            }}"
        )
        .into(),
        expected_data,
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
            expect_links(None).into(),
            PatchCollection {
                patch:
                    r#"[{"op":"add","path":"/Book/Fields/-","value":{"Name":"rating","Kind":4}}]"#
                        .into(),
                ..Default::default()
            }
            .into(),
            expect_links(Some(Value::Null)).into(),
            UpdateDoc {
                collection: "Book".into(),
                doc_id: Text::reference("book"),
                doc_map: json!({ "rating": 5 }),
                expected_data: json!({}),
                ..Default::default()
            }
            .into(),
            expect_links(Some(json!(5))).into(),
        ],
        ..Default::default()
    }
    .execute();
}
