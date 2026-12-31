//! Queries over what is left, the current state: indexes, relations, views and
//! subscriptions answer as over any collection.

use integration_test::actions::{
    Actions, AddDoc, AddView, RefreshViews, Request, SubscriptionRequest,
};
use integration_test::m;
use integration_test::scenario::{captures, Common, Text};
use serde_json::{json, Value};

use super::{add, collection, delete, request, run, run_on, update, SUBSCRIBERS};

#[test]
#[mantra_macros::req_test("defra.dagless.query")]
fn indexes_follow_updates_and_deletes() {
    run(vec![
        collection(
            "type User @dagless {
                email: String @index(unique: true)
                age: Int @index
                note: String @fulltext
                place: [Float32!] @index(vector: {dimensions: 2, hnsw: {metric: EUCLIDEAN}})
            }",
        ),
        add("User", "john", json!({ "email": "j@x", "age": 21, "note": "red orchard", "place": [0.0, 0.0] })),
        add("User", "ada", json!({ "email": "a@x", "age": 36, "note": "blue lake", "place": [9.0, 9.0] })),
        AddDoc {
            collection: "User".into(),
            doc_map: Some(json!({ "email": "j@x", "age": 1 })),
            expected_error: Some(
                "can not index a doc's field(s) that violates unique index".into(),
            ),
            ..Default::default()
        }
        .into(),
        update("User", "john", json!({ "email": "new@x", "age": 50, "note": "cobalt", "place": [8.0, 8.0] })),
        request(r#"query { User(filter: {email: {_eq: "j@x"}}) { age } }"#, json!({ "User": [] })),
        request(
            r#"query { User(filter: {email: {_eq: "new@x"}}) { age } }"#,
            json!({ "User": [{ "age": 50 }] }),
        ),
        request("query { User(filter: {age: {_lt: 30}}) { age } }", json!({ "User": [] })),
        request(
            "query { User(order: {age: DESC}, limit: 1) { age } }",
            json!({ "User": [{ "age": 50 }] }),
        ),
        request(
            r#"query { User(filter: {_alias: {score: {_gt: 0}}}) { age score: BM25(query: "orchard", fields: ["note"]) } }"#,
            json!({ "User": [] }),
        ),
        request(
            r#"query { User(filter: {_alias: {score: {_gt: 0}}}) { age score: BM25(query: "cobalt", fields: ["note"]) } }"#,
            json!({ "User": [{ "age": 50, "score": m::positive() }] }),
        ),
        request(
            "query { User(order: {_alias: {near: DESC}}, limit: 1) { age near: SIMILARITY(place: {vector: [7.0, 7.0]}) } }",
            json!({ "User": [m::object(json!({ "age": 50 }))] }),
        ),
        delete("User", "john"),
        request("query { User(filter: {age: {_gt: 0}}) { age } }", json!({ "User": [{ "age": 36 }] })),
        request("query { COUNT(User: {}) }", json!({ "COUNT": 1 })),
    ]);
}

/// Relations work both ways between a dagless and a normal collection, and
/// so does a view over the dagless one.
#[test]
#[mantra_macros::req_test("defra.dagless.query")]
fn relations_and_views_read_it() {
    run(vec![
        collection(
            "type Author { name: String books: [Book] }
             type Book @dagless { title: String pages: Int author: Author }",
        ),
        add("Author", "ada", json!({ "name": "Ada" })),
        add("Book", "first", json!({ "title": "First", "pages": 10, "_authorID": m::r("ada") })),
        add("Book", "second", json!({ "title": "Second", "pages": 20, "_authorID": m::r("ada") })),
        request(
            "query { Author { name books(order: {title: ASC}) { title } total: SUM(books: {field: pages}) } }",
            json!({ "Author": [{
                "name": "Ada",
                "books": [{ "title": "First" }, { "title": "Second" }],
                "total": 30,
            }] }),
        ),
        request(
            r#"query { Book(filter: {author: {name: {_eq: "Ada"}}, pages: {_gt: 10}}) { title author { name } } }"#,
            json!({ "Book": [{ "title": "Second", "author": { "name": "Ada" } }] }),
        ),
        AddView {
            query: "Book { title }".into(),
            sdl: "type Titles @storage(mode: OnDemand) { title: String }".into(),
            ..Default::default()
        }
        .into(),
        delete("Book", "first"),
        request("query { Titles { title } }", json!({ "Titles": [{ "title": "Second" }] })),
    ]);
}

/// A stored view over a dagless collection follows creates, updates and
/// deletes at each refresh, whichever mode stores it.
#[test]
#[mantra_macros::req_test("defra.dagless.query")]
fn a_stored_view_shows_updates_after_a_refresh() {
    for mode in ["Materialized", "MaterializedPerPull"] {
        run(vec![
            collection("type User @dagless { name: String }"),
            add("User", "john", json!({ "name": "John" })),
            add("User", "ada", json!({ "name": "Ada" })),
            AddView {
                query: "User { name }".into(),
                sdl: format!("type Names @storage(mode: {mode}) {{ name: String }}").into(),
                ..Default::default()
            }
            .into(),
            names(&["Ada", "John"]),
            update("User", "john", json!({ "name": "Johnny" })),
            RefreshViews::default().into(),
            names(&["Ada", "Johnny"]),
            delete("User", "ada"),
            add("User", "fred", json!({ "name": "Fred" })),
            RefreshViews::default().into(),
            names(&["Fred", "Johnny"]),
        ]);
    }
}

fn names(expected: &[&str]) -> Actions {
    let rows: Vec<Value> = expected
        .iter()
        .map(|name| json!({ "name": name }))
        .collect();
    request(
        "query { Names(order: {name: ASC}) { name } }",
        json!({ "Names": rows }),
    )
}

/// A normal document read at a commit, by a query or by a subscription, shows
/// the dagless document it points at as it is now, its only state.
#[test]
#[mantra_macros::req_test("defra.dagless.query")]
fn a_document_read_at_a_commit_shows_the_current_related_one() {
    let written_by =
        |name: &str| json!({ "Book": [{ "title": "First", "author": { "name": name } }] });
    let subscribe = |request: Option<Text>, events: Value| -> Actions {
        SubscriptionRequest {
            subscription: "books".into(),
            expected_count: request.is_some().then_some(1),
            request,
            expected_data: events,
            ..Default::default()
        }
        .into()
    };
    run_on(
        SUBSCRIBERS,
        vec![
            collection(
                "type Author @dagless { name: String books: [Book] }
                 type Book { title: String author: Author }",
            ),
            add("Author", "ada", json!({ "name": "Ada" })),
            subscribe(
                Some("subscription { Book { title author { name } } }".into()),
                Value::Null,
            ),
            retried(AddDoc {
                collection: "Book".into(),
                doc_map: Some(json!({ "title": "First", "_authorID": m::r("ada") })),
                ..Default::default()
            }),
            subscribe(None, json!({ "events": [{ "data": written_by("Ada") }] })),
            Request {
                request: "query { Book { _version { cid } } }".into(),
                common: Common {
                    capture: captures([("first", "/data/Book/0/_version/0/cid")]),
                    ..Default::default()
                },
                ..Default::default()
            }
            .into(),
            update("Author", "ada", json!({ "name": "Zoe" })),
            request(
                Text::concat([
                    Text::from("query { Book(cid: \""),
                    Text::reference("first"),
                    Text::from("\") { title author { name } } }"),
                ]),
                written_by("Zoe"),
            ),
        ],
    );
}

fn retried(action: AddDoc) -> Actions {
    AddDoc {
        common: Common {
            retry: true,
            ..action.common
        },
        ..action
    }
    .into()
}

/// A subscriber gets the document at each create and update; a
/// subscription to commits gets none.
#[test]
#[mantra_macros::req_test("defra.dagless.query")]
fn a_subscription_delivers_creates_and_updates() {
    let subscribe = |name: &str, query: &str, count: i64| -> Actions {
        SubscriptionRequest {
            subscription: name.into(),
            request: Some(query.into()),
            expected_count: Some(count),
            ..Default::default()
        }
        .into()
    };
    let delivered = |name: &str, events: Value| -> Actions {
        SubscriptionRequest {
            subscription: name.into(),
            expected_data: json!({ "events": events }),
            ..Default::default()
        }
        .into()
    };
    run_on(
        SUBSCRIBERS,
        vec![
            collection("type User @dagless { name: String age: Int }"),
            subscribe("creates", "subscription { User { name age } }", 1),
            subscribe("commits", "subscription { _commits { cid } }", 0),
            retried(AddDoc {
                collection: "User".into(),
                doc_map: Some(json!({ "name": "John", "age": 21 })),
                ..Default::default()
            }),
            delivered(
                "creates",
                json!([{ "data": { "User": [{ "name": "John", "age": 21 }] } }]),
            ),
            subscribe("updates", "subscription { User { name age } }", 1),
            request(
                Text::from("mutation { update_User(filter: {}, input: {age: 22}) { age } }"),
                json!({ "update_User": [{ "age": 22 }] }),
            ),
            delivered(
                "updates",
                json!([{ "data": { "User": [{ "name": "John", "age": 22 }] } }]),
            ),
            delivered("commits", json!([])),
        ],
    );
}
