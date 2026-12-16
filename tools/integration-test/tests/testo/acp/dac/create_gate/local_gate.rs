//! A collection whose policy gates creates, governed or not, under the local
//! ACP: `create: author->publish` is decided in the create's transaction over
//! the relationship the document's bound field carries.

use integration_test::actions::{AddDACActorRelationship, AddDoc, Request};
use integration_test::scenario::{captures, Common, Text};
use integration_test::test_case::TestCase;
use serde_json::json;

use super::common::{add_collection, add_policy, sdl, Action, CLIENTS, LIBRARY};

const BOUND: &str = r#"
    type Book @governed(root: "root-a") @policy(id: "{library}", resource: "book") {
        title: String
        author: Author @immutable @policy(relation: "author")
    }
    type Author @policy(id: "{library}", resource: "author") {
        name: String
    }
"#;

/// `BOUND` without its governance root.
fn ungoverned() -> String {
    BOUND.replace(r#"@governed(root: "root-a") "#, "")
}

/// Identity 1 adds the library, the collections `schema` defines and the
/// author Mike, and makes identity 2 Mike's publisher.
fn library_with_a_publisher(schema: &str) -> Vec<Action> {
    vec![
        add_policy(LIBRARY, "library"),
        add_collection(schema, &["library"], None),
        AddDoc {
            collection: "Author".into(),
            doc_map: Some(json!({ "name": "Mike" })),
            common: Common {
                identity_seed: Some(1),
                capture: captures([("mike", "/docID")]),
                ..Default::default()
            },
            ..Default::default()
        }
        .into(),
        AddDACActorRelationship {
            collection: "Author".into(),
            doc_id: Text::reference("mike"),
            relation: "publisher".into(),
            target_identity_seed: Some(2),
            expected_data: json!({ "existedAlready": false }),
            common: Common {
                identity_seed: Some(1),
                ..Default::default()
            },
            ..Default::default()
        }
        .into(),
    ]
}

/// `add_Book` of Dune by Mike, as identity `seed` (anonymous without one).
fn add_dune(seed: Option<u64>, expected_error: Option<&str>) -> Action {
    Request {
        request: sdl(
            r#"mutation { add_Book(input: {title: "Dune", author: "{mike}"}) { title } }"#,
            &["mike"],
        ),
        expected_data: if expected_error.is_none() {
            json!({ "add_Book": [{ "title": "Dune" }] })
        } else {
            serde_json::Value::Null
        },
        expected_error: expected_error.map(Into::into),
        common: Common {
            identity_seed: seed,
            ..Default::default()
        },
        ..Default::default()
    }
    .into()
}

#[test]
#[mantra_macros::req_test("defra.acp.create_gate.local")]
fn a_refused_create_stores_nothing_and_an_admitted_one_takes_its_id() {
    admitted_through_the_author(integration_test::scenario_id!(), BOUND);
}

#[test]
#[mantra_macros::req_test("defra.acp.create_gate.local")]
#[mantra_macros::req_test("defra.acp.create_gate.binding")]
fn a_create_through_a_linked_document_needs_no_governed_collection() {
    admitted_through_the_author(integration_test::scenario_id!(), &ungoverned());
}

/// In the collections `schema` defines, identity 3 may not create a book of
/// Mike's and identity 2, his publisher, may; the stored link lets identity 2
/// read it and not identity 3.
fn admitted_through_the_author(id: &'static str, schema: &str) {
    let mut actions = library_with_a_publisher(schema);
    actions.extend([
        // Identity 3 may not publish for Mike: refused in the transaction,
        // so the document ID stays free.
        add_dune(Some(3), Some("not authorized to create document ")),
        // Identity 2 may: the same content gets the same ID, which is free.
        add_dune(Some(2), None),
        // The stored relationship lets Mike's publisher read the book.
        Request {
            request: r#"query { Book { title } }"#.into(),
            expected_data: json!({ "Book": [{ "title": "Dune" }] }),
            common: Common {
                identity_seed: Some(2),
                ..Default::default()
            },
            ..Default::default()
        }
        .into(),
        Request {
            request: r#"query { Book { title } }"#.into(),
            expected_data: json!({ "Book": [] }),
            common: Common {
                identity_seed: Some(3),
                ..Default::default()
            },
            ..Default::default()
        }
        .into(),
    ]);
    TestCase {
        id,
        actions,
        client_types: Some(CLIENTS),
        ..Default::default()
    }
    .execute();
}

#[test]
#[mantra_macros::req_test("defra.acp.create_gate.local")]
fn an_anonymous_create_is_the_nodes_and_is_judged_as_the_nodes() {
    let mut actions = library_with_a_publisher(BOUND);
    actions.extend([
        add_collection(
            &ungoverned()
                .replace("type Book", "type Novel")
                .replace("type Author", "type Writer")
                .replace("author: Author", "author: Writer"),
            &["library"],
            None,
        ),
        AddDoc {
            collection: "Writer".into(),
            doc_map: Some(json!({ "name": "Ursula" })),
            common: Common {
                identity_seed: Some(1),
                capture: captures([("ursula", "/docID")]),
                ..Default::default()
            },
            ..Default::default()
        }
        .into(),
        // The node is no publisher of Mike's: its create is refused by the
        // log, governed collection or not, as any other creator's would be.
        add_dune(None, Some("refuses its create by did:")),
        Request {
            request: sdl(
                r#"mutation { add_Novel(input: {title: "Earthsea", author: "{ursula}"}) { title } }"#,
                &["ursula"],
            ),
            expected_error: Some("refuses its create by did:".into()),
            ..Default::default()
        }
        .into(),
    ]);
    TestCase {
        id: integration_test::scenario_id!(),
        actions,
        client_types: Some(CLIENTS),
        ..Default::default()
    }
    .execute();
}
