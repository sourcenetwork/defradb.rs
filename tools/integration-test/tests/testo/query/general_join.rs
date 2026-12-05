use integration_test::actions::{AddCollection, AddDoc, NewNode, Request};
use integration_test::m;
use integration_test::scenario::{captures, Common};
use integration_test::test_case::TestCase;
use integration_test::ClientType;
use serde_json::json;

const RUST_CLIENTS: &[ClientType] = &[ClientType::InProcess, ClientType::RustHttp, ClientType::Cli];

#[test]
#[mantra_macros::req_test("defra.query.general-join")]
fn joins_two_collections_by_scalar_fields() {
    TestCase {
        id: integration_test::scenario_id!(),
        actions: vec![
            AddCollection {
                sdl: r#"
                    type Book {
                        title: String
                        authorKey: String
                    }

                    type Author {
                        name: String
                        key: String @index
                    }
                "#
                .into(),
                ..Default::default()
            }
            .into(),
            AddDoc {
                collection: "Author".into(),
                doc_map: Some(json!({"name": "Alice", "key": "a"})),
                ..Default::default()
            }
            .into(),
            AddDoc {
                collection: "Author".into(),
                doc_map: Some(json!({"name": "Bob", "key": "b"})),
                ..Default::default()
            }
            .into(),
            AddDoc {
                collection: "Book".into(),
                doc_map: Some(json!({"title": "One", "authorKey": "a"})),
                ..Default::default()
            }
            .into(),
            AddDoc {
                collection: "Book".into(),
                doc_map: Some(json!({"title": "Two", "authorKey": "missing"})),
                ..Default::default()
            }
            .into(),
            Request {
                request: r#"
                    query {
                        Book(order: {title: ASC}) {
                            title
                            author: _join(collection: "Author", on: {authorKey: "key"}) {
                                name
                            }
                        }
                    }
                "#
                .into(),
                expected_data: json!({
                    "Book": [
                        {"title": "One", "author": [{"name": "Alice"}]},
                        {"title": "Two", "author": []},
                    ],
                }),
                ..Default::default()
            }
            .into(),
        ],
        ..Default::default()
    }
    .execute();
}

#[test]
#[mantra_macros::req_test("defra.query.general-join")]
fn applies_child_filter_order_and_limit() {
    TestCase {
        id: integration_test::scenario_id!(),
        actions: vec![
            AddCollection {
                sdl: r#"
                    type Book { title: String authorKey: String }
                    type Author { name: String key: String rank: Int }
                "#
                .into(),
                ..Default::default()
            }
            .into(),
            AddDoc {
                collection: "Book".into(),
                doc_map: Some(json!({"title": "One", "authorKey": "x"})),
                ..Default::default()
            }
            .into(),
            AddDoc {
                collection: "Author".into(),
                doc_map: Some(json!({"name": "Low", "key": "x", "rank": 1})),
                ..Default::default()
            }
            .into(),
            AddDoc {
                collection: "Author".into(),
                doc_map: Some(json!({"name": "Second", "key": "x", "rank": 3})),
                ..Default::default()
            }
            .into(),
            AddDoc {
                collection: "Author".into(),
                doc_map: Some(json!({"name": "First", "key": "x", "rank": 2})),
                ..Default::default()
            }
            .into(),
            Request {
                request: r#"
                    query {
                        Book {
                            title
                            authors: _join(
                                collection: "Author",
                                on: {authorKey: "key"},
                                filter: {rank: {_gt: 1}},
                                order: {rank: ASC},
                                limit: 1
                            ) {
                                name
                                rank
                            }
                        }
                    }
                "#
                .into(),
                expected_data: json!({
                    "Book": [
                        {"title": "One", "authors": [{"name": "First", "rank": 2}]},
                    ],
                }),
                ..Default::default()
            }
            .into(),
        ],
        ..Default::default()
    }
    .execute();
}

#[test]
#[mantra_macros::req_test("defra.query.general-join")]
fn joins_on_multiple_fields() {
    TestCase {
        id: integration_test::scenario_id!(),
        actions: vec![
            AddCollection {
                sdl: r#"
                    type Event { tenant: String code: Int label: String }
                    type Account { tenant: String code: Int name: String }
                "#
                .into(),
                ..Default::default()
            }
            .into(),
            AddDoc {
                collection: "Event".into(),
                doc_map: Some(json!({"tenant": "t1", "code": 7, "label": "e"})),
                ..Default::default()
            }
            .into(),
            AddDoc {
                collection: "Account".into(),
                doc_map: Some(json!({"tenant": "t1", "code": 7, "name": "match"})),
                ..Default::default()
            }
            .into(),
            AddDoc {
                collection: "Account".into(),
                doc_map: Some(json!({"tenant": "t1", "code": 8, "name": "wrong code"})),
                ..Default::default()
            }
            .into(),
            AddDoc {
                collection: "Account".into(),
                doc_map: Some(json!({"tenant": "t2", "code": 7, "name": "wrong tenant"})),
                ..Default::default()
            }
            .into(),
            Request {
                request: r#"
                    query {
                        Event {
                            label
                            accounts: _join(
                                collection: "Account",
                                on: {tenant: "tenant", code: "code"}
                            ) {
                                name
                            }
                        }
                    }
                "#
                .into(),
                expected_data: json!({
                    "Event": [
                        {"label": "e", "accounts": [{"name": "match"}]},
                    ],
                }),
                ..Default::default()
            }
            .into(),
        ],
        ..Default::default()
    }
    .execute();
}

#[test]
#[mantra_macros::req_test("defra.query.general-join")]
fn joins_on_doc_id_on_either_side() {
    TestCase {
        id: integration_test::scenario_id!(),
        actions: vec![
            AddCollection {
                sdl: r#"
                    type Book { title: String authorRef: String }
                    type Author { name: String bookID: String }
                "#
                .into(),
                ..Default::default()
            }
            .into(),
            AddDoc {
                collection: "Author".into(),
                doc_map: Some(json!({"name": "by reference", "bookID": "unset"})),
                common: Common {
                    capture: captures([("author", "/docID")]),
                    ..Default::default()
                },
                ..Default::default()
            }
            .into(),
            AddDoc {
                collection: "Book".into(),
                doc_map: Some(json!({"title": "One", "authorRef": m::r("author")})),
                common: Common {
                    capture: captures([("book", "/docID")]),
                    ..Default::default()
                },
                ..Default::default()
            }
            .into(),
            AddDoc {
                collection: "Author".into(),
                doc_map: Some(json!({"name": "by doc id", "bookID": m::r("book")})),
                ..Default::default()
            }
            .into(),
            Request {
                request: r#"
                    query {
                        Book {
                            title
                            byDocID: _join(collection: "Author", on: {_docID: "bookID"}) {
                                name
                            }
                            byReference: _join(collection: "Author", on: {authorRef: "_docID"}) {
                                name
                            }
                        }
                    }
                "#
                .into(),
                expected_data: json!({
                    "Book": [{
                        "title": "One",
                        "byDocID": [{"name": "by doc id"}],
                        "byReference": [{"name": "by reference"}],
                    }],
                }),
                ..Default::default()
            }
            .into(),
        ],
        ..Default::default()
    }
    .execute();
}

#[test]
#[mantra_macros::req_test("defra.query.general-join")]
fn rejects_an_unknown_join_field() {
    TestCase {
        id: integration_test::scenario_id!(),
        actions: vec![
            AddCollection {
                sdl: r#"
                    type Book { title: String authorKey: String }
                    type Author { name: String key: String }
                "#
                .into(),
                ..Default::default()
            }
            .into(),
            Request {
                request: r#"
                    query {
                        Book {
                            _join(collection: "Author", on: {missing: "key"}) {
                                name
                            }
                        }
                    }
                "#
                .into(),
                expected_error: Some("unknown field: missing".into()),
                ..Default::default()
            }
            .into(),
        ],
        ..Default::default()
    }
    .execute();
}

fn add(collection: &str, doc: serde_json::Value) -> integration_test::actions::Actions {
    AddDoc {
        collection: collection.into(),
        doc_map: Some(doc),
        ..Default::default()
    }
    .into()
}

fn sdl(text: &str) -> integration_test::actions::Actions {
    AddCollection {
        sdl: text.into(),
        ..Default::default()
    }
    .into()
}

fn refused(request: &str, error: &str) -> integration_test::actions::Actions {
    Request {
        request: request.into(),
        expected_error: Some(error.into()),
        ..Default::default()
    }
    .into()
}

/// `offset` and `limit` page each source document's own matches once.
#[test]
#[mantra_macros::req_test("defra.query.general-join")]
fn pages_each_parents_matches_once() {
    TestCase::from_actions(vec![
        sdl("type Book { title: String authorKey: String } type Author { name: String key: String rank: Int }"),
        add("Book", json!({"title": "One", "authorKey": "x"})),
        add("Book", json!({"title": "Two", "authorKey": "y"})),
        add("Author", json!({"name": "A", "key": "x", "rank": 1})),
        add("Author", json!({"name": "B", "key": "x", "rank": 2})),
        add("Author", json!({"name": "C", "key": "x", "rank": 3})),
        add("Author", json!({"name": "D", "key": "y", "rank": 4})),
        add("Author", json!({"name": "E", "key": "y", "rank": 5})),
        Request {
            request: r#"query {
                Book(order: {title: ASC}) {
                    title
                    a: _join(collection: "Author", on: {authorKey: "key"}, order: {rank: ASC}, limit: 1, offset: 1) { name }
                }
            }"#
            .into(),
            expected_data: json!({
                "Book": [
                    {"title": "One", "a": [{"name": "B"}]},
                    {"title": "Two", "a": [{"name": "E"}]},
                ],
            }),
            ..Default::default()
        }
        .into(),
    ])
    .execute();
}

/// A null join field matches nothing, not even a null on the other side.
#[test]
#[mantra_macros::req_test("defra.query.general-join")]
fn a_null_join_field_matches_nothing() {
    TestCase::from_actions(vec![
        sdl("type Book { title: String authorKey: String } type Author { name: String key: String }"),
        add("Book", json!({"title": "NoKey"})),
        add("Book", json!({"title": "Keyed", "authorKey": "x"})),
        add("Author", json!({"name": "NoKeyAuthor"})),
        add("Author", json!({"name": "Keyed", "key": "x"})),
        Request {
            request: r#"query {
                Book(order: {title: ASC}) {
                    title
                    a: _join(collection: "Author", on: {authorKey: "key"}) { name }
                }
            }"#
            .into(),
            expected_data: json!({
                "Book": [
                    {"title": "Keyed", "a": [{"name": "Keyed"}]},
                    {"title": "NoKey", "a": []},
                ],
            }),
            ..Default::default()
        }
        .into(),
    ])
    .execute();
}

/// A `_join` is refused where it would be dropped or rendered wrong: below a
/// relation, inside another `_join`, and around a nested selection.
#[test]
#[mantra_macros::req_test("defra.query.general-join")]
fn refuses_joins_it_cannot_render() {
    TestCase::from_actions(vec![
        sdl(r#"
            type Shelf { name: String books: [Book] }
            type Book { title: String authorKey: String shelf: Shelf }
            type Author { name: String key: String cityKey: String }
            type City { name: String key: String }
        "#),
        refused(
            r#"query { Shelf { name books { title a: _join(collection: "Author", on: {authorKey: "key"}) { name } } } }"#,
            "a general join is only supported on a top-level selection",
        ),
        refused(
            r#"query { Book { title a: _join(collection: "Author", on: {authorKey: "key"}) { name c: _join(collection: "City", on: {cityKey: "key"}) { name } } } }"#,
            "general join selections do not support nested selections",
        ),
        refused(
            r#"query { Book { title a: _join(collection: "Book", on: {authorKey: "authorKey"}) { title shelf { name } } } }"#,
            "general join selections do not support nested selections",
        ),
        refused(
            r#"query { Book { title a: _join(collection: "Author", on: {authorKey: "key"}, filter: {key: {_bogus: 1}}) { name } } }"#,
            r#"In field "_bogus": Unknown field."#,
        ),
    ])
    .execute();
}

/// A mutation renders its documents without a query plan's join, so a
/// `_join` anywhere in its selection, below a relation too, is refused
/// instead of dropped, and nothing is written.
#[test]
#[mantra_macros::req_test("defra.query.general-join")]
fn refuses_a_join_in_a_mutation_selection() {
    TestCase::from_actions(vec![
        sdl(r#"
            type Book { title: String authorKey: String author: Author }
            type Author { name: String key: String books: [Book] }
        "#),
        refused(
            r#"mutation { create_Book(input: {title: "One", authorKey: "x"}) { title a: _join(collection: "Author", on: {authorKey: "key"}) { name } } }"#,
            "a general join is not supported in a mutation's selection",
        ),
        refused(
            r#"mutation { create_Author(input: {name: "A", key: "x"}) { name books { title a: _join(collection: "Author", on: {authorKey: "key"}) { name } } } }"#,
            "a general join is not supported in a mutation's selection",
        ),
        Request {
            request: "query { Book { title } Author { name } }".into(),
            expected_data: json!({ "Book": [], "Author": [] }),
            ..Default::default()
        }
        .into(),
    ])
    .execute();
}

/// A target selection of at most the node's join-row limit is joined; one over
/// it is refused with the limit and the advice to narrow it.
#[test]
#[mantra_macros::req_test("defra.query.general-join")]
fn refuses_a_target_selection_over_the_configured_row_cap() {
    TestCase {
        id: integration_test::scenario_id!(),
        client_types: Some(RUST_CLIENTS),
        actions: vec![
            NewNode {
                query_max_join_rows: Some(2),
                ..Default::default()
            }
            .into(),
            sdl("type Book { title: String authorKey: String } type Author { name: String key: String }")
                .into(),
            add("Book", json!({"title": "One", "authorKey": "x"})).into(),
            add("Author", json!({"name": "A", "key": "x"})).into(),
            add("Author", json!({"name": "B", "key": "x"})).into(),
            Request {
                request: r#"query {
                    Book {
                        title
                        a: _join(collection: "Author", on: {authorKey: "key"}, filter: {key: {_eq: "x"}}) { name }
                    }
                }"#
                .into(),
                expected_data: json!({
                    "Book": [{"title": "One", "a": [{"name": "A"}, {"name": "B"}]}],
                }),
                ..Default::default()
            }
            .into(),
            add("Author", json!({"name": "C", "key": "x"})).into(),
            Request {
                request: r#"query {
                    Book {
                        title
                        a: _join(collection: "Author", on: {authorKey: "key"}, filter: {key: {_eq: "x"}}) { name }
                    }
                }"#
                .into(),
                expected_error: Some(
                    "general join scanned more than 2 target documents; narrow the target selection \
                     with a filter"
                        .into(),
                ),
                ..Default::default()
            }
            .into(),
        ],
        ..Default::default()
    }
    .execute();
}
