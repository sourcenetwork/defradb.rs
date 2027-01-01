//! A view's related documents answer the fields a query asks for, under the names it
//! gives them (`defra.view.related_fields`).

use integration_test::actions::{Actions, AddCollection, AddDoc, AddView, RefreshViews, Request};
use integration_test::m;
use integration_test::scenario::{captures, Common};
use integration_test::test_case::TestCase;
use integration_test::ClientType;
use serde_json::{json, Value};

pub(super) const VIEWS: [&str; 3] = ["Live", "Kept", "Stored"];

/// The storage mode of each of `VIEWS`.
pub(super) const MODES: [&str; 3] = ["OnDemand", "Dagless", "Materialized"];

fn add(collection: &str, doc: Value, name: &str) -> Actions {
    AddDoc {
        collection: collection.into(),
        doc_map: Some(doc),
        common: Common {
            capture: captures([(name, "/docID")]),
            ..Default::default()
        },
        ..Default::default()
    }
    .into()
}

/// A view with its source query and its types.
pub(super) fn view(query: &str, sdl: String) -> Actions {
    AddView {
        query: query.into(),
        sdl: sdl.into(),
        ..Default::default()
    }
    .into()
}

/// Runs `requests` over a view of each storage mode, of authors, their books and
/// the publisher of each book.
fn run(requests: impl IntoIterator<Item = Actions>) {
    let views = VIEWS.into_iter().zip(MODES).map(|(name, mode)| {
        view(
            "Author { name books { called: name publisher { name city } } }",
            format!(
                "type {name} @storage(mode: {mode}) {{ name: String books: [{name}Book] }}\n\
                 interface {name}Book {{ called: String publisher: {name}Publisher }}\n\
                 interface {name}Publisher {{ name: String city: String }}"
            ),
        )
    });
    run_over(views, requests);
}

/// Runs `requests` over `views` of one author with a published book.
pub(super) fn run_over(
    views: impl IntoIterator<Item = Actions>,
    requests: impl IntoIterator<Item = Actions>,
) {
    let mut actions = vec![
        AddCollection {
            sdl: "type Author { name: String books: [Book] } \
                  type Publisher { name: String city: String books: [Book] } \
                  type Book { name: String pages: Int author: Author publisher: Publisher }"
                .into(),
            ..Default::default()
        }
        .into(),
        add("Author", json!({ "name": "Harper Lee" }), "author"),
        add(
            "Publisher",
            json!({ "name": "Lippincott", "city": "Philadelphia" }),
            "publisher",
        ),
        add(
            "Book",
            json!({
                "name": "To Kill a Mockingbird",
                "pages": 281,
                "author": m::r("author"),
                "publisher": m::r("publisher"),
            }),
            "book",
        ),
    ];
    actions.extend(views);
    actions.push(RefreshViews::default().into());
    actions.extend(requests);
    TestCase {
        client_types: Some(&[ClientType::InProcess, ClientType::RustHttp, ClientType::Cli]),
        ..TestCase::from_actions(actions)
    }
    .execute();
}

pub(super) fn answers(view: &str, selection: &str, expected: Value) -> Actions {
    Request {
        request: format!("query {{ {view} {{ {selection} }} }}").into(),
        expected_data: json!({ view: [expected] }),
        ..Default::default()
    }
    .into()
}

pub(super) fn refused(view: &str, selection: &str, error: String) -> Actions {
    Request {
        request: format!("query {{ {view} {{ {selection} }} }}").into(),
        expected_error: Some(error),
        ..Default::default()
    }
    .into()
}

#[test]
#[mantra_macros::req_test("defra.view.related_fields")]
fn renamed_fields_of_related_documents_answer_under_their_new_names() {
    run(VIEWS.into_iter().flat_map(|view| {
        [
            answers(
                view,
                "works: books { title: called again: called house: publisher { called: name city } }",
                json!({ "works": [{
                    "title": "To Kill a Mockingbird",
                    "again": "To Kill a Mockingbird",
                    "house": { "called": "Lippincott", "city": "Philadelphia" },
                }] }),
            ),
            // One field takes the name of another.
            answers(
                view,
                "books { publisher { name: city city: name } }",
                json!({ "books": [{
                    "publisher": { "name": "Philadelphia", "city": "Lippincott" },
                }] }),
            ),
        ]
    }));
}

#[test]
#[mantra_macros::req_test("defra.view.related_fields")]
fn related_documents_answer_only_what_was_asked() {
    run(VIEWS.into_iter().map(|view| {
        answers(
            view,
            "books { publisher { city } }",
            json!({ "books": [{ "publisher": { "city": "Philadelphia" } }] }),
        )
    }));
}

#[test]
#[mantra_macros::req_test("defra.view.related_fields")]
fn a_related_document_selected_twice_answers_both_selections() {
    run(VIEWS.into_iter().flat_map(|view| {
        let publisher = json!({ "name": "Lippincott", "city": "Philadelphia" });
        [
            answers(
                view,
                "books { called } books { publisher { name } publisher { city } }",
                json!({ "books": [{
                    "called": "To Kill a Mockingbird",
                    "publisher": publisher,
                }] }),
            ),
            answers(
                view,
                "titles: books { called } houses: books { publisher { city } }",
                json!({
                    "titles": [{ "called": "To Kill a Mockingbird" }],
                    "houses": [{ "publisher": { "city": "Philadelphia" } }],
                }),
            ),
        ]
    }));
}

#[test]
#[mantra_macros::req_test("defra.view.related_fields")]
fn a_field_a_related_type_does_not_have_is_refused() {
    run(VIEWS.into_iter().flat_map(|view| {
        [
            refused(
                view,
                "books { pages }",
                format!("Cannot query field \"pages\" on type \"{view}Book\"."),
            ),
            refused(
                view,
                "books { publisher { country } }",
                format!("Cannot query field \"country\" on type \"{view}Publisher\"."),
            ),
        ]
    }));
}
