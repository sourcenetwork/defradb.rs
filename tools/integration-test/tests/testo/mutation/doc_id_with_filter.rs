//! An update or a delete that names document IDs and a filter writes only the
//! named documents the filter matches (`defra.request.mutation_doc_id_filter`).

use integration_test::actions::{Actions, AddCollection, AddDoc, Request};
use integration_test::m;
use integration_test::scenario::{captures, Common, Text};
use integration_test::test_case::TestCase;
use serde_json::{json, Value};

fn doc(collection: &str, capture: &str, fields: Value) -> Actions {
    AddDoc {
        collection: collection.into(),
        doc_map: Some(fields),
        common: Common {
            capture: captures([(capture, "/docID")]),
            ..Default::default()
        },
        ..Default::default()
    }
    .into()
}

/// Book `a` is Ann's, `b` is Bob's, and `c` is Ann's too.
fn library() -> Vec<Actions> {
    vec![
        AddCollection {
            sdl: "type Person { name: String books: [Book] }
                  type Book { title: String genre: String author: Person }"
                .into(),
            ..Default::default()
        }
        .into(),
        doc("Person", "ann", json!({ "name": "Ann" })),
        doc("Person", "bob", json!({ "name": "Bob" })),
        doc(
            "Book",
            "a",
            json!({ "title": "a", "genre": "x", "author": m::r("ann") }),
        ),
        doc(
            "Book",
            "b",
            json!({ "title": "b", "genre": "y", "author": m::r("bob") }),
        ),
        doc(
            "Book",
            "c",
            json!({ "title": "c", "genre": "x", "author": m::r("ann") }),
        ),
    ]
}

/// Runs `command` on books `a` and `b` with `filter`, which must write
/// `written` and leave every other book alone.
fn writes(id: &'static str, command: &str, input: &str, filter: &str, written: &[&str]) {
    let titles = |titles: &[&str]| -> Value {
        titles
            .iter()
            .map(|title| json!({ "title": title }))
            .collect()
    };
    let mut actions = library();
    actions.push(
        Request {
            request: Text::concat([
                Text::from(format!("mutation {{ {command}_Book(docID: [\"")),
                Text::reference("a"),
                Text::from("\", \""),
                Text::reference("b"),
                Text::from(format!("\"], filter: {{{filter}}}{input}) {{ title }} }}")),
            ]),
            expected_data: json!({ format!("{command}_Book"): titles(written) }),
            ..Default::default()
        }
        .into(),
    );
    let (query, left): (&str, Vec<&str>) = match command {
        "delete" => (
            "query { Book(order: {title: ASC}) { title } }",
            ["a", "b", "c"]
                .into_iter()
                .filter(|title| !written.contains(title))
                .collect(),
        ),
        _ => (
            r#"query { Book(filter: {genre: {_eq: "z"}}, order: {title: ASC}) { title } }"#,
            written.to_vec(),
        ),
    };
    actions.push(
        Request {
            request: query.into(),
            expected_data: json!({ "Book": titles(&left) }),
            ..Default::default()
        }
        .into(),
    );
    TestCase {
        id,
        ..TestCase::from_actions(actions)
    }
    .execute();
}

const SET: &str = r#", input: {genre: "z"}"#;
const BY_ANN: &str = r#"author: {name: {_eq: "Ann"}}"#;
const BY_NOBODY: &str = r#"author: {name: {_eq: "Cid"}}"#;

#[test]
#[mantra_macros::req_test("defra.request.mutation_doc_id_filter")]
fn an_update_of_named_documents_keeps_the_condition_on_a_relation() {
    writes(
        integration_test::scenario_id!(),
        "update",
        SET,
        BY_ANN,
        &["a"],
    );
}

#[test]
#[mantra_macros::req_test("defra.request.mutation_doc_id_filter")]
fn an_update_of_named_documents_keeps_the_condition_on_an_unmatched_relation() {
    writes(
        integration_test::scenario_id!(),
        "update",
        SET,
        BY_NOBODY,
        &[],
    );
}

#[test]
#[mantra_macros::req_test("defra.request.mutation_doc_id_filter")]
fn an_update_of_named_documents_keeps_the_condition_on_a_field() {
    writes(
        integration_test::scenario_id!(),
        "update",
        SET,
        r#"genre: {_eq: "x"}"#,
        &["a"],
    );
}

#[test]
#[mantra_macros::req_test("defra.request.mutation_doc_id_filter")]
fn an_update_of_named_documents_keeps_the_condition_on_a_field_and_a_relation() {
    writes(
        integration_test::scenario_id!(),
        "update",
        SET,
        r#"genre: {_eq: "y"}, author: {name: {_eq: "Ann"}}"#,
        &[],
    );
}

#[test]
#[mantra_macros::req_test("defra.request.mutation_doc_id_filter")]
fn an_update_of_named_documents_keeps_the_condition_on_an_alternative_of_both() {
    writes(
        integration_test::scenario_id!(),
        "update",
        SET,
        r#"_or: [{genre: {_eq: "y"}}, {author: {name: {_eq: "Ann"}}}]"#,
        &["a", "b"],
    );
}

#[test]
#[mantra_macros::req_test("defra.request.mutation_doc_id_filter")]
fn a_delete_of_named_documents_keeps_the_condition_on_a_relation() {
    writes(
        integration_test::scenario_id!(),
        "delete",
        "",
        BY_ANN,
        &["a"],
    );
}

#[test]
#[mantra_macros::req_test("defra.request.mutation_doc_id_filter")]
fn a_delete_of_named_documents_keeps_the_condition_on_an_unmatched_relation() {
    writes(
        integration_test::scenario_id!(),
        "delete",
        "",
        BY_NOBODY,
        &[],
    );
}

#[test]
#[mantra_macros::req_test("defra.request.mutation_doc_id_filter")]
fn a_delete_of_named_documents_keeps_the_condition_on_a_field() {
    writes(
        integration_test::scenario_id!(),
        "delete",
        "",
        r#"genre: {_eq: "x"}"#,
        &["a"],
    );
}

#[test]
#[mantra_macros::req_test("defra.request.mutation_doc_id_filter")]
fn a_delete_of_named_documents_keeps_the_condition_on_a_field_and_a_relation() {
    writes(
        integration_test::scenario_id!(),
        "delete",
        "",
        r#"genre: {_eq: "y"}, author: {name: {_eq: "Ann"}}"#,
        &[],
    );
}

#[test]
#[mantra_macros::req_test("defra.request.mutation_doc_id_filter")]
fn a_delete_of_named_documents_keeps_the_condition_on_an_alternative_of_both() {
    writes(
        integration_test::scenario_id!(),
        "delete",
        "",
        r#"_or: [{genre: {_eq: "y"}}, {author: {name: {_eq: "Ann"}}}]"#,
        &["a", "b"],
    );
}
