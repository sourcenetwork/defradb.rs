use integration_test::actions::{AddCollection, AddDoc, Request};
use integration_test::m;
use integration_test::scenario::{captures, Common};
use integration_test::test_case::TestCase;
use serde_json::json;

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
