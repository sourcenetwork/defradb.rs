use integration_test::actions::{Actions, AddCollection, AddDoc, AddView, RefreshViews, Request};
use integration_test::m;
use integration_test::scenario::{captures, Common};
use integration_test::test_case::TestCase;
use serde_json::{json, Value};
use testo::action::ActionInstance;

fn add_doc(collection: &str, capture: &'static str, doc: Value) -> ActionInstance<Actions> {
    AddDoc {
        collection: collection.into(),
        doc_map: Some(doc),
        common: Common {
            capture: captures([(capture, "/docID")]),
            ..Default::default()
        },
        ..Default::default()
    }
    .into()
}

/// One relation selected twice under two names fills both fields of the view,
/// at the top level and inside another list, on a live and a stored view.
#[test]
#[mantra_macros::req_test("defra.view.query_arguments")]
fn view_relation_selected_twice_fills_both_aliases() {
    let mut actions = vec![AddCollection {
        sdl: r#"
            type Publisher {
                name: String
                authors: [Author]
            }
            type Author {
                name: String
                publisher: Publisher
                books: [Book]
            }
            type Book {
                title: String
                rating: Int
                author: Author
            }
        "#
        .into(),
        ..Default::default()
    }
    .into()];
    let views = [("Live", "OnDemand"), ("Stored", "Materialized")];
    for (prefix, storage) in views {
        actions.push(
            AddView {
                query: r#"
                    Author {
                        name
                        worst: books(order: {rating: ASC}, limit: 1) { title }
                        best: books(order: {rating: DESC}, limit: 1) { title }
                    }
                "#
                .into(),
                sdl: format!(
                    r#"
                        type {prefix}Authors @storage(mode: {storage}) {{
                            name: String
                            worst: [{prefix}Worst]
                            best: [{prefix}Best]
                        }}
                        interface {prefix}Worst {{ title: String }}
                        interface {prefix}Best {{ title: String }}
                    "#
                )
                .into(),
                ..Default::default()
            }
            .into(),
        );
        actions.push(
            AddView {
                query: r#"
                    Publisher {
                        name
                        writers: authors {
                            name
                            worst: books(order: {rating: ASC}, limit: 1) { title }
                            best: books(order: {rating: DESC}, limit: 1) { title }
                        }
                    }
                "#
                .into(),
                sdl: format!(
                    r#"
                        type {prefix}Publishers @storage(mode: {storage}) {{
                            name: String
                            writers: [{prefix}Writer]
                        }}
                        interface {prefix}Writer {{
                            name: String
                            worst: [{prefix}WriterWorst]
                            best: [{prefix}WriterBest]
                        }}
                        interface {prefix}WriterWorst {{ title: String }}
                        interface {prefix}WriterBest {{ title: String }}
                    "#
                )
                .into(),
                ..Default::default()
            }
            .into(),
        );
    }
    actions.push(add_doc("Publisher", "publisher", json!({ "name": "P" })));
    actions.push(add_doc(
        "Author",
        "author",
        json!({ "name": "Ann", "_publisherID": m::r("publisher") }),
    ));
    for (title, rating) in [("Mid", 2), ("Low", 1), ("High", 3)] {
        actions.push(add_doc(
            "Book",
            title,
            json!({ "title": title, "rating": rating, "_authorID": m::r("author") }),
        ));
    }
    for view in ["StoredAuthors", "StoredPublishers"] {
        actions.push(
            RefreshViews {
                collection_name: Some(view.into()),
                ..Default::default()
            }
            .into(),
        );
    }
    let ann = json!({
        "name": "Ann",
        "worst": [{ "title": "Low" }],
        "best": [{ "title": "High" }],
    });
    let books = "name worst { title } best { title }";
    for (prefix, _) in views {
        let mut authors = serde_json::Map::new();
        authors.insert(format!("{prefix}Authors"), json!([ann.clone()]));
        actions.push(
            Request {
                request: format!("query {{ {prefix}Authors {{ {books} }} }}").into(),
                expected_data: Value::Object(authors),
                ..Default::default()
            }
            .into(),
        );
        let mut publishers = serde_json::Map::new();
        publishers.insert(
            format!("{prefix}Publishers"),
            json!([{ "name": "P", "writers": [ann.clone()] }]),
        );
        actions.push(
            Request {
                request: format!("query {{ {prefix}Publishers {{ name writers {{ {books} }} }} }}")
                    .into(),
                expected_data: Value::Object(publishers),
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
