//! One field selected more than once, under different result keys.

use integration_test::actions::{Actions, AddCollection, AddDoc, AddView, Request};
use integration_test::m;
use integration_test::scenario::{captures, Common, Text};
use integration_test::test_case::TestCase;
use serde_json::{json, Value};

fn schema() -> Actions {
    AddCollection {
        sdl: "type Author { name: String age: Int books: [Book] } \
              type Book { title: String author: Author }"
            .into(),
        ..Default::default()
    }
    .into()
}

fn author() -> Actions {
    AddDoc {
        collection: "Author".into(),
        doc_map: Some(json!({ "name": "John", "age": 21 })),
        common: Common {
            capture: captures([("author", "/docID")]),
            ..Default::default()
        },
        ..Default::default()
    }
    .into()
}

fn book(title: &str) -> Actions {
    AddDoc {
        collection: "Book".into(),
        doc_map: Some(json!({ "title": title, "author": m::r("author") })),
        ..Default::default()
    }
    .into()
}

fn book_with_id_captured(title: &str) -> Actions {
    AddDoc {
        collection: "Book".into(),
        doc_map: Some(json!({ "title": title, "author": m::r("author") })),
        common: Common {
            capture: captures([("book", "/docID")]),
            ..Default::default()
        },
        ..Default::default()
    }
    .into()
}

fn answers(request: &str, expected_data: Value) -> Actions {
    Request {
        request: request.into(),
        expected_data,
        ..Default::default()
    }
    .into()
}

fn run(id: &'static str, actions: Vec<Actions>) {
    TestCase {
        id,
        actions: actions.into_iter().map(Into::into).collect(),
        ..Default::default()
    }
    .execute();
}

#[test]
#[mantra_macros::req_test("go.query.simple.select.alias")]
fn a_field_selected_under_two_aliases_answers_both() {
    run(integration_test::scenario_id!(), vec![
        schema(),
        author(),
        answers(
            "query { Author(filter: {name: {_eq: \"John\"}}) { a: name b: name name x: age y: age } }",
            json!({ "Author": [{ "a": "John", "b": "John", "name": "John", "x": 21, "y": 21 }] }),
        ),
    ]);
}

#[test]
#[mantra_macros::req_test("go.query.simple.select.alias")]
fn a_doc_id_selected_under_two_aliases_answers_both() {
    run(
        integration_test::scenario_id!(),
        vec![
            schema(),
            author(),
            answers(
                "query { Author { a: _docID b: _docID } }",
                json!({ "Author": [{ "a": m::r("author"), "b": m::r("author") }] }),
            ),
            book_with_id_captured("Sea"),
            answers(
                "query { Author { books { a: _docID b: _docID } } }",
                json!({ "Author": [{ "books": [{ "a": m::r("book"), "b": m::r("book") }] }] }),
            ),
        ],
    );
}

#[test]
#[mantra_macros::req_test("go.query.simple.select.alias")]
fn a_mutation_answers_a_field_under_two_aliases() {
    run(integration_test::scenario_id!(), vec![
        schema(),
        answers(
            "mutation { add_Author(input: {name: \"Ann\", age: 30}) { a: name b: name c: _deleted d: _deleted e: _docID f: _docID } }",
            json!({
                "add_Author": [{
                    "a": "Ann",
                    "b": "Ann",
                    "c": false,
                    "d": false,
                    "e": m::all(json!([m::doc_id(), m::same("id")])),
                    "f": m::all(json!([m::doc_id(), m::same("id")])),
                }]
            }),
        ),
        answers(
            "mutation { update_Author(filter: {name: {_eq: \"Ann\"}}, input: {age: 31}) { a: age b: age } }",
            json!({ "update_Author": [{ "a": 31, "b": 31 }] }),
        ),
        answers(
            "mutation { upsert_Author(filter: {name: {_eq: \"Ann\"}}, add: {name: \"Ann\", age: 1}, update: {age: 32}) { a: age b: age } }",
            json!({ "upsert_Author": [{ "a": 32, "b": 32 }] }),
        ),
    ]);
}

#[test]
#[mantra_macros::req_test("go.query.simple.select.alias")]
fn an_update_answers_its_status_under_two_aliases() {
    run(integration_test::scenario_id!(), vec![
        schema(),
        author(),
        answers(
            "mutation { update_Author(filter: {name: {_eq: \"John\"}}, input: {age: 31}) { a: _deleted b: _deleted } }",
            json!({ "update_Author": [{ "a": false, "b": false }] }),
        ),
        answers(
            "mutation { upsert_Author(filter: {name: {_eq: \"John\"}}, add: {name: \"John\", age: 1}, update: {age: 32}) { a: _deleted b: _deleted } }",
            json!({ "upsert_Author": [{ "a": false, "b": false }] }),
        ),
    ]);
}

#[test]
#[mantra_macros::req_test("go.query.simple.select.alias")]
fn a_related_record_answers_a_field_under_two_aliases() {
    run(
        integration_test::scenario_id!(),
        vec![
            schema(),
            author(),
            book("Sea"),
            answers(
                "query { Author { books { a: title b: title } } }",
                json!({ "Author": [{ "books": [{ "a": "Sea", "b": "Sea" }] }] }),
            ),
            answers(
                "query { Book { author { a: name b: name } } }",
                json!({ "Book": [{ "author": { "a": "John", "b": "John" } }] }),
            ),
        ],
    );
}

#[test]
#[mantra_macros::req_test("go.query.simple.select.alias")]
fn a_view_over_two_aliases_of_a_field_answers_both() {
    run(
        integration_test::scenario_id!(),
        vec![
            schema(),
            author(),
            AddView {
                query: "Author { a: name b: name }".into(),
                sdl: "type AuthorView @storage(mode: OnDemand) { a: String b: String }".into(),
                ..Default::default()
            }
            .into(),
            answers(
                "query { AuthorView { a b } }",
                json!({ "AuthorView": [{ "a": "John", "b": "John" }] }),
            ),
        ],
    );
}

#[test]
#[mantra_macros::req_test("go.query.simple.select.alias")]
fn a_delete_answers_its_status_under_two_aliases() {
    run(integration_test::scenario_id!(), vec![
        schema(),
        author(),
        answers(
            "mutation { delete_Author(filter: {name: {_eq: \"John\"}}) { a: _deleted b: _deleted x: name y: name } }",
            json!({ "delete_Author": [{ "a": true, "b": true, "x": "John", "y": "John" }] }),
        ),
    ]);
}

#[test]
#[mantra_macros::req_test("go.query.simple.select.alias")]
fn a_relation_id_on_the_secondary_side_answers_under_two_aliases() {
    run(
        integration_test::scenario_id!(),
        vec![
            AddCollection {
                sdl: "type Author { name: String published: Book @primary } \
                      type Book { title: String author: Author }"
                    .into(),
                ..Default::default()
            }
            .into(),
            AddDoc {
                collection: "Book".into(),
                doc_map: Some(json!({ "title": "Sea" })),
                common: Common {
                    capture: captures([("book", "/docID")]),
                    ..Default::default()
                },
                ..Default::default()
            }
            .into(),
            AddDoc {
                collection: "Author".into(),
                doc_map: Some(json!({ "name": "John", "published": m::r("book") })),
                common: Common {
                    capture: captures([("author", "/docID")]),
                    ..Default::default()
                },
                ..Default::default()
            }
            .into(),
            answers(
                "query { Book { a: _authorID b: _authorID } }",
                json!({ "Book": [{ "a": m::r("author"), "b": m::r("author") }] }),
            ),
        ],
    );
}

#[test]
#[mantra_macros::req_test("go.query.simple.select.alias")]
fn a_join_answers_typename_and_deleted_under_two_aliases() {
    run(
        integration_test::scenario_id!(),
        vec![
            schema(),
            author(),
            book("Sea"),
            answers(
                "query { Author { a: __typename b: __typename x: _deleted y: _deleted books { c: __typename d: __typename z: _deleted w: _deleted title } } }",
                json!({ "Author": [{
                    "a": "Author",
                    "b": "Author",
                    "x": false,
                    "y": false,
                    "books": [{ "c": "Book", "d": "Book", "z": false, "w": false, "title": "Sea" }],
                }] }),
            ),
        ],
    );
}

#[test]
#[mantra_macros::req_test("go.query.simple.select.alias")]
fn a_mutation_answers_a_related_record_under_aliases() {
    run(
        integration_test::scenario_id!(),
        vec![
            schema(),
            author(),
            Request {
                request: Text::concat([
                    Text::from(r#"mutation { add_Book(input: {title: "Sea", author: ""#),
                    Text::reference("author"),
                    Text::from(r#""}) { title author { a: name b: name } } }"#),
                ]),
                expected_data: json!({
                    "add_Book": [{ "title": "Sea", "author": { "a": "John", "b": "John" } }]
                }),
                ..Default::default()
            }
            .into(),
        ],
    );
}
