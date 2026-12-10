//! License: AGPL-3.0-only OR LicenseRef-BSL-tests. Copyright 2026 Democratized Data Foundation.
//!
//! A foreign key that leads a composite index: joins, relation filters and
//! counts read it with the foreign key's value alone, which is a prefix of the
//! index key and must still find every child, joined, filtered or counted.

use integration_test::actions::{Actions, AddCollection, AddDoc, Request};
use integration_test::m;
use integration_test::scenario::{captures, Common, Text};
use integration_test::test_case::TestCase;
use serde_json::{json, Value};
use testo::action::ActionInstance;

type Action = ActionInstance<Actions>;

const SDL: &str = r#"
    type Author {
        name: String
        books: [Book]
    }

    type Book @index(includes: [{field: "_authorID"}, {field: "title"}]) {
        title: String
        note: String
        author: Author
    }
"#;

/// Ann and Bob, and Ann's two books and Bob's one.
fn authors_and_books() -> Vec<Action> {
    let schema = AddCollection {
        sdl: SDL.into(),
        ..Default::default()
    };
    let doc = |collection: &str, capture: &str, fields: Value| AddDoc {
        collection: collection.into(),
        doc_map: Some(fields),
        common: Common {
            capture: captures([(capture, "/docID")]),
            ..Default::default()
        },
        ..Default::default()
    };

    vec![
        schema.into(),
        doc("Author", "ann", json!({ "name": "Ann" })).into(),
        doc("Author", "bob", json!({ "name": "Bob" })).into(),
        doc("Book", "a", json!({ "title": "a", "author": m::r("ann") })).into(),
        doc("Book", "b", json!({ "title": "b", "author": m::r("ann") })).into(),
        doc("Book", "c", json!({ "title": "c", "author": m::r("bob") })).into(),
    ]
}

#[test]
#[mantra_macros::req_test("defra.index.query.composite-prefix-scan")]
fn full_key_match_on_a_non_unique_composite_index_returns_every_document_with_those_values() {
    let mut actions = authors_and_books();
    // A second book by Ann titled "a", told apart by its unindexed note: two
    // documents share every indexed field's value, and the index is not unique.
    actions.push(
        AddDoc {
            collection: "Book".into(),
            doc_map: Some(json!({ "title": "a", "note": "a second copy", "author": m::r("ann") })),
            ..Default::default()
        }
        .into(),
    );
    actions.push(
        Request {
            request: Text::concat([
                Text::from(r#"query { Book(filter: {_authorID: {_eq: ""#),
                Text::reference("ann"),
                Text::from(r#""}, title: {_eq: "a"}}) { title } }"#),
            ]),
            expected_data: json!({ "Book": [{ "title": "a" }, { "title": "a" }] }),
            ..Default::default()
        }
        .into(),
    );
    scenario(integration_test::scenario_id!(), actions).execute();
}

fn scenario(id: &'static str, actions: Vec<Action>) -> TestCase {
    TestCase {
        id,
        actions,
        ..Default::default()
    }
}

#[test]
#[mantra_macros::req_test("defra.index.query.composite-prefix-scan")]
fn join_through_a_foreign_key_that_leads_a_composite_index_returns_every_child() {
    let mut actions = authors_and_books();
    actions.push(
        Request {
            request: r#"query {
                Author(order: {name: ASC}) {
                    name
                    books(order: {title: ASC}) {
                        title
                    }
                }
            }"#
            .into(),
            expected_data: json!({ "Author": [
                { "name": "Ann", "books": [{ "title": "a" }, { "title": "b" }] },
                { "name": "Bob", "books": [{ "title": "c" }] },
            ] }),
            ..Default::default()
        }
        .into(),
    );
    // One parent in scope, so the join looks the children up by that parent's ID alone.
    actions.push(
        Request {
            request: r#"query {
                Author(filter: {name: {_eq: "Ann"}}) {
                    name
                    books(order: {title: ASC}) {
                        title
                    }
                }
            }"#
            .into(),
            expected_data: json!({ "Author": [
                { "name": "Ann", "books": [{ "title": "a" }, { "title": "b" }] },
            ] }),
            ..Default::default()
        }
        .into(),
    );
    scenario(integration_test::scenario_id!(), actions).execute();
}

#[test]
#[mantra_macros::req_test("defra.index.query.composite-prefix-scan")]
fn filter_through_a_relation_whose_foreign_key_leads_a_composite_index_returns_every_match() {
    let mut actions = authors_and_books();
    actions.push(
        Request {
            request: r#"query {
                Book(filter: {author: {name: {_eq: "Ann"}}}, order: {title: ASC}) {
                    title
                }
            }"#
            .into(),
            expected_data: json!({ "Book": [{ "title": "a" }, { "title": "b" }] }),
            ..Default::default()
        }
        .into(),
    );
    scenario(integration_test::scenario_id!(), actions).execute();
}

#[test]
#[mantra_macros::req_test("defra.index.query.composite-prefix-scan")]
fn count_of_children_read_through_a_foreign_key_that_leads_a_composite_index() {
    let mut actions = authors_and_books();
    actions.push(
        Request {
            request: r#"query {
                Author(order: {name: ASC}) {
                    name
                    COUNT(books: {})
                }
            }"#
            .into(),
            expected_data: json!({ "Author": [
                { "name": "Ann", "COUNT": 2 },
                { "name": "Bob", "COUNT": 1 },
            ] }),
            ..Default::default()
        }
        .into(),
    );
    scenario(integration_test::scenario_id!(), actions).execute();
}

#[test]
#[mantra_macros::req_test("defra.index.query.composite-prefix-scan")]
fn filter_on_the_leading_field_of_a_composite_index_returns_every_match() {
    let mut actions = authors_and_books();
    actions.push(
        Request {
            request: Text::concat([
                Text::from(r#"query { Book(filter: {_authorID: {_eq: ""#),
                Text::reference("ann"),
                Text::from(r#""}}, order: {title: ASC}) { title } }"#),
            ]),
            expected_data: json!({ "Book": [{ "title": "a" }, { "title": "b" }] }),
            ..Default::default()
        }
        .into(),
    );
    scenario(integration_test::scenario_id!(), actions).execute();
}
