//! A subscription whose root field is a plain collection selection reads that
//! one collection. An update another collection publishes reaches it as no
//! result and runs no query (#3939); a relation or `_join` selection still
//! reads its root collection alone, and `_commits` keeps every update.
//! Go filters a plain `Select` by collection the same way (`#4909`) and leaves
//! `_commits` unfiltered. Go has no `_join` selection, so the `_join` test runs
//! only where `_join` does. The skip count is the Rust node's
//! (`query::subscription::skipped_updates`), so the tests that read it run on
//! the clients that reach a Rust node in this process.

use integration_test::actions::{
    AddCollection, AddCollectionSubscription, AddDoc, AddView, ConnectPeers, NewNode,
    PatchCollection, Request, SubscriptionRequest, WaitForPeersEvents, WaitForSync,
};
use integration_test::scenario::{captures, Common, Text};
use integration_test::test_case::TestCase;
use integration_test::{m, ClientType};
use serde_json::{json, Value};

/// The clients that reach a Rust node running in this process, which counts
/// the updates its subscriptions skip.
const COUNTING: &[ClientType] = &[ClientType::InProcess, ClientType::RustHttp];

const BOOKS: &str = r#"
type Author { name: String }
type Doc { label: String authorId: String author: Author }
type Other { label: String }
"#;

fn user(collection: &str, label: &str) -> Value {
    json!({ "data": { collection: [{ "_docID": m::doc_id(), "label": label }] } })
}

fn add(collection: &str, label: &str) -> Request {
    Request {
        request: format!(
            r#"mutation {{ add_{collection}(input: {{label: "{label}"}}) {{ label }} }}"#
        )
        .into(),
        expected_data: json!({ format!("add_{collection}"): [{ "label": label }] }),
        ..Default::default()
    }
}

/// A subscription on `Doc` receives a `Doc` write and not an `Other` one, on
/// every client, Go's included. That the `Other` write ran no query is
/// `another_collections_update_is_skipped_before_its_query`: its query,
/// scoped to an `Other` document, would return no rows either way.
#[test]
#[mantra_macros::req_test("defra.events.collection.skip-other")]
fn a_subscription_receives_no_result_for_another_collections_update() {
    TestCase {
        id: integration_test::scenario_id!(),
        actions: vec![
            AddCollection {
                sdl: BOOKS.into(),
                ..Default::default()
            }
            .into(),
            SubscriptionRequest {
                subscription: "docs".into(),
                request: Some("subscription { Doc { _docID label } }".into()),
                expected_count: Some(1),
                ..Default::default()
            }
            .into(),
            // Another collection's write first: it must reach the stream as
            // nothing at all.
            add("Other", "elsewhere").into(),
            add("Doc", "here").into(),
            SubscriptionRequest {
                subscription: "docs".into(),
                expected_data: json!({ "events": [user("Doc", "here")] }),
                ..Default::default()
            }
            .into(),
        ],
        ..Default::default()
    }
    .execute();
}

/// The control: an update of the subscribed collection is always delivered.
#[test]
#[mantra_macros::req_test("defra.events.collection.own")]
fn a_root_collections_update_is_delivered() {
    TestCase {
        id: integration_test::scenario_id!(),
        actions: vec![
            AddCollection {
                sdl: BOOKS.into(),
                ..Default::default()
            }
            .into(),
            SubscriptionRequest {
                subscription: "docs".into(),
                request: Some("subscription { Doc { _docID label } }".into()),
                expected_count: Some(2),
                ..Default::default()
            }
            .into(),
            add("Doc", "one").into(),
            add("Doc", "two").into(),
            SubscriptionRequest {
                subscription: "docs".into(),
                expected_data: json!({
                    "events": [user("Doc", "one"), user("Doc", "two")],
                }),
                ..Default::default()
            }
            .into(),
        ],
        ..Default::default()
    }
    .execute();
}

/// A relation selection reads its root collection alone: an `Author` write
/// delivers nothing, a `Doc` write delivers.
#[test]
#[mantra_macros::req_test("defra.events.collection.root")]
fn a_relations_collection_update_is_not_delivered() {
    TestCase {
        id: integration_test::scenario_id!(),
        actions: vec![
            AddCollection {
                sdl: BOOKS.into(),
                ..Default::default()
            }
            .into(),
            SubscriptionRequest {
                subscription: "docs".into(),
                request: Some("subscription { Doc { _docID label author { name } } }".into()),
                expected_count: Some(1),
                ..Default::default()
            }
            .into(),
            Request {
                request: r#"mutation { add_Author(input: {name: "Tolkien"}) { name } }"#.into(),
                expected_data: json!({ "add_Author": [{ "name": "Tolkien" }] }),
                ..Default::default()
            }
            .into(),
            add("Doc", "one").into(),
            SubscriptionRequest {
                subscription: "docs".into(),
                expected_data: json!({
                    "events": [{
                        "data": { "Doc": [{
                            "_docID": m::doc_id(),
                            "label": "one",
                            "author": null,
                        }] },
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

/// A `_join` selection reads its root collection alone too: an `Author` write
/// delivers nothing, a `Doc` write delivers.
#[test]
#[mantra_macros::req_test("defra.events.collection.root")]
fn a_joined_collections_update_is_not_delivered() {
    TestCase {
        id: integration_test::scenario_id!(),
        // Go refuses `_join` as an unknown field (defra.query.general-join).
        client_types: Some(&[ClientType::InProcess, ClientType::RustHttp]),
        actions: vec![
            AddCollection {
                sdl: BOOKS.into(),
                ..Default::default()
            }
            .into(),
            SubscriptionRequest {
                subscription: "docs".into(),
                request: Some(
                    r#"subscription { Doc { _docID label _join(collection: "Author", on: {authorId: "_docID"}) { name } } }"#
                        .into(),
                ),
                expected_count: Some(1),
                ..Default::default()
            }
            .into(),
            Request {
                request: r#"mutation { add_Author(input: {name: "Tolkien"}) { name } }"#.into(),
                expected_data: json!({ "add_Author": [{ "name": "Tolkien" }] }),
                ..Default::default()
            }
            .into(),
            add("Doc", "one").into(),
            SubscriptionRequest {
                subscription: "docs".into(),
                expected_data: json!({
                    "events": [{
                        "data": { "Doc": [{
                            "_docID": m::doc_id(),
                            "label": "one",
                            "_join": null,
                        }] },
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

/// `_commits` names no collection and keeps every update, as it does today.
#[test]
#[mantra_macros::req_test("defra.events.collection.unfiltered")]
fn a_commits_subscription_stays_unfiltered() {
    TestCase {
        id: integration_test::scenario_id!(),
        actions: vec![
            AddCollection {
                sdl: BOOKS.into(),
                ..Default::default()
            }
            .into(),
            SubscriptionRequest {
                subscription: "commits".into(),
                request: Some("subscription { _commits { docID } }".into()),
                expected_count: Some(2),
                ..Default::default()
            }
            .into(),
            add("Other", "elsewhere").into(),
            add("Doc", "here").into(),
            SubscriptionRequest {
                subscription: "commits".into(),
                expected_data: json!({
                    "events": [
                        { "data": { "_commits": [{ "docID": m::doc_id() }] } },
                        { "data": { "_commits": [{ "docID": m::doc_id() }] } },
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

/// The skip itself: another collection's write runs no query. It is counted
/// once, and the subscribed collection's write after it still delivers.
#[test]
#[mantra_macros::req_test("defra.events.collection.skip-other")]
fn another_collections_update_is_skipped_before_its_query() {
    TestCase {
        id: integration_test::scenario_id!(),
        client_types: Some(COUNTING),
        actions: vec![
            AddCollection {
                sdl: BOOKS.into(),
                ..Default::default()
            }
            .into(),
            SubscriptionRequest {
                subscription: "docs".into(),
                request: Some("subscription { Doc { _docID label } }".into()),
                expected_count: Some(1),
                ..Default::default()
            }
            .into(),
            add("Other", "elsewhere").into(),
            // Delivered after the skipped write, so the count is read once
            // the stream has handled both.
            add("Doc", "here").into(),
            SubscriptionRequest {
                subscription: "docs".into(),
                expected_data: json!({ "events": [user("Doc", "here")] }),
                expected_skipped: Some(1),
                ..Default::default()
            }
            .into(),
        ],
        ..Default::default()
    }
    .execute();
}

/// A live view reads its source collection, whose writes carry the source's
/// collection ID: a subscription on the view skips none of them.
#[test]
#[mantra_macros::req_test("defra.events.collection.unfiltered")]
fn a_live_views_subscription_skips_no_source_update() {
    TestCase {
        id: integration_test::scenario_id!(),
        client_types: Some(COUNTING),
        actions: vec![
            AddCollection {
                sdl: BOOKS.into(),
                ..Default::default()
            }
            .into(),
            AddView {
                query: "Doc { label }".into(),
                sdl: "type DocView @materialized(if: false) { label: String }".into(),
                ..Default::default()
            }
            .into(),
            SubscriptionRequest {
                subscription: "view".into(),
                request: Some("subscription { DocView { label } }".into()),
                ..Default::default()
            }
            .into(),
            add("Doc", "here").into(),
            SubscriptionRequest {
                subscription: "view".into(),
                expected_data: json!({ "events": [] }),
                expected_skipped: Some(0),
                ..Default::default()
            }
            .into(),
        ],
        ..Default::default()
    }
    .execute();
}

fn on(node: &str) -> Common {
    Common {
        node: Some(node.into()),
        ..Default::default()
    }
}

/// A merge of the subscribed collection is delivered: its update carries the
/// collection version ID in `collection_id` and the stable ID only in its
/// observation field. Both nodes run a patched version, so that version ID
/// is not the stable ID, which a collection's first version shares.
#[test]
#[mantra_macros::req_test("defra.events.collection.own")]
fn a_merged_update_of_the_subscribed_collection_is_delivered() {
    let users = "type Users { Name: String }";
    let patch =
        r#"[{ "op": "add", "path": "/Users/Fields/-", "value": {"Name": "Email", "Kind": 11} }]"#;
    TestCase {
        id: integration_test::scenario_id!(),
        actions: vec![
            NewNode {
                network: true,
                common: on("db0"),
                ..Default::default()
            }
            .into(),
            NewNode {
                network: true,
                common: on("db1"),
                ..Default::default()
            }
            .into(),
            AddCollection {
                sdl: users.into(),
                common: on("db0"),
                ..Default::default()
            }
            .into(),
            AddCollection {
                sdl: users.into(),
                common: on("db1"),
                ..Default::default()
            }
            .into(),
            PatchCollection {
                patch: patch.into(),
                common: on("db0"),
                ..Default::default()
            }
            .into(),
            PatchCollection {
                patch: patch.into(),
                common: on("db1"),
                ..Default::default()
            }
            .into(),
            ConnectPeers {
                target: "db0".into(),
                common: on("db1"),
                ..Default::default()
            }
            .into(),
            AddCollectionSubscription {
                collections: vec!["Users".into()],
                common: on("db1"),
                ..Default::default()
            }
            .into(),
            SubscriptionRequest {
                subscription: "users".into(),
                request: Some("subscription { Users { Name } }".into()),
                expected_count: Some(1),
                common: on("db1"),
                ..Default::default()
            }
            .into(),
            WaitForPeersEvents {
                start: true,
                common: on("db0"),
                ..Default::default()
            }
            .into(),
            WaitForPeersEvents {
                start: true,
                common: on("db1"),
                ..Default::default()
            }
            .into(),
            AddDoc {
                collection: "Users".into(),
                doc_map: Some(json!({ "Name": "John" })),
                common: Common {
                    node: Some("db0".into()),
                    retry: true,
                    capture: captures([("doc", "/docID")]),
                    ..Default::default()
                },
                ..Default::default()
            }
            .into(),
            WaitForSync {
                doc_id: Some(Text::reference("doc")),
                common: Common {
                    node: Some("db0".into()),
                    capture: captures([("head", "/cid")]),
                    ..Default::default()
                },
                ..Default::default()
            }
            .into(),
            WaitForSync {
                doc_id: Some(Text::reference("doc")),
                cid: Some(Text::reference("head")),
                expected_data: json!({}),
                common: on("db1"),
                ..Default::default()
            }
            .into(),
            SubscriptionRequest {
                subscription: "users".into(),
                expected_data: json!({ "events": [{ "data": { "Users": [{ "Name": "John" }] } }] }),
                common: on("db1"),
                ..Default::default()
            }
            .into(),
        ],
        without_db: true,
        ..Default::default()
    }
    .execute();
}
