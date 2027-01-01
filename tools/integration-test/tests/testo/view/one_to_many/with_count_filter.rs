//! A view whose query filters on an aggregate of a relation: the rows the
//! filter leaves out are absent, and the others are returned.

use integration_test::actions::{Actions, AddCollection, AddDoc, AddView, Request};
use integration_test::m;
use integration_test::scenario::{captures, Common, Eventually};
use integration_test::test_case::TestCase;
use serde_json::{json, Value};

fn add(collection: &str, doc: Value, capture: &str) -> Actions {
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

/// Adds a view of the authors with a book, stored as `mode`, over three
/// authors of whom the first and the last have none.
fn authors_with_books(id: &'static str, mode: &str) {
    TestCase {
        id,
        actions: vec![
            AddCollection {
                sdl: "type Author { name: String books: [Book] } \
                      type Book { name: String author: Author }"
                    .into(),
                ..Default::default()
            }
            .into(),
            add("Author", json!({"name": "Ann"}), "ann"),
            add("Author", json!({"name": "Bob"}), "bob"),
            add("Author", json!({"name": "Cat"}), "cat"),
            add(
                "Book",
                json!({"name": "Dune", "_authorID": m::r("bob")}),
                "dune",
            ),
            AddView {
                query: "Author(filter: {_alias: {n: {_gt: 0}}}) { name n: COUNT(books: {}) }"
                    .into(),
                sdl: format!("type AuthorView @storage(mode: {mode}) {{ name: String n: Int }}")
                    .into(),
                ..Default::default()
            }
            .into(),
            Request {
                request: "query { AuthorView { name n } }".into(),
                expected_data: json!({"AuthorView": [{"name": "Bob", "n": 1}]}),
                common: Common {
                    eventually: Some(Eventually {
                        timeout_millis: Some(10_000),
                        ..Default::default()
                    }),
                    ..Default::default()
                },
                ..Default::default()
            }
            .into(),
        ]
        .into_iter()
        .map(|action: Actions| action.into())
        .collect(),
        client_types: Some(&[
            integration_test::ClientType::InProcess,
            integration_test::ClientType::RustHttp,
            integration_test::ClientType::Cli,
        ]),
        ..Default::default()
    }
    .execute();
}

#[test]
#[mantra_macros::req_test("defra.view.stored_query.aggregate_filter")]
fn an_on_demand_view_leaves_out_the_rows_an_aggregate_filter_excludes() {
    authors_with_books(integration_test::scenario_id!(), "OnDemand");
}

#[test]
#[mantra_macros::req_test("defra.view.stored_query.aggregate_filter")]
fn a_stored_view_leaves_out_the_rows_an_aggregate_filter_excludes() {
    authors_with_books(integration_test::scenario_id!(), "Dagless");
}
