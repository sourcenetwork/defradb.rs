//! An equality lookup through a composite foreign-key index finds the child docs.
//! Copyright 2026 Democratized Data Foundation.

use integration_test::actions::{Actions, AddCollection, AddDoc, Request};
use integration_test::m;
use integration_test::scenario::{captures, Common};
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

/// The devices carry a composite index whose first field is the FK to their owner.
fn workshop() -> Vec<Actions> {
    vec![
        AddCollection {
            sdl: r#"
                type User {
                    name: String
                    devices: [Device]
                }
                type Manufacturer {
                    name: String
                    devices: [Device]
                }
                type Device @index(includes: [{field: "_ownerID"}, {field: "_manufacturerID"}]) {
                    model: String
                    owner: User
                    manufacturer: Manufacturer
                }
            "#
            .into(),
            ..Default::default()
        }
        .into(),
        doc("User", "john", json!({ "name": "John" })),
        doc("User", "jane", json!({ "name": "Jane" })),
        doc("Manufacturer", "apple", json!({ "name": "Apple" })),
        doc("Manufacturer", "sony", json!({ "name": "Sony" })),
        doc(
            "Device",
            "macbook",
            json!({
                "model": "MacBook Pro",
                "owner": m::r("john"),
                "manufacturer": m::r("apple"),
            }),
        ),
        doc(
            "Device",
            "playstation",
            json!({
                "model": "PlayStation 5",
                "owner": m::r("john"),
                "manufacturer": m::r("sony"),
            }),
        ),
        doc(
            "Device",
            "walkman",
            json!({
                "model": "Walkman",
                "owner": m::r("jane"),
                "manufacturer": m::r("sony"),
            }),
        ),
    ]
}

/// Neither the matching documents nor their children have a promised order.
fn expect(id: &'static str, request: &str, root: &str, expected_data: Value) {
    run(id, workshop(), request, root, expected_data);
}

/// Runs `request` over `setup` with `root` left unordered.
fn run(id: &'static str, setup: Vec<Actions>, request: &str, root: &str, expected_data: Value) {
    let mut actions = setup;
    actions.push(
        Request {
            request: request.into(),
            expected_data,
            common: Common {
                unordered_documents: vec![root.into()],
                ..Default::default()
            },
            ..Default::default()
        }
        .into(),
    );
    TestCase {
        id,
        actions: actions.into_iter().map(Into::into).collect(),
        ..Default::default()
    }
    .execute();
}

#[test]
#[mantra_macros::req_test("defra.index.relation.composite-fk-lookup")]
fn one_parent_finds_its_children_through_a_composite_fk_index() {
    expect(
        integration_test::scenario_id!(),
        r#"
            query {
                User(filter: {name: {_eq: "Jane"}}) {
                    name
                    devices { model }
                }
            }
        "#,
        "/data/User",
        json!({
            "User": [{ "name": "Jane", "devices": [{ "model": "Walkman" }] }],
        }),
    );
}

#[test]
#[mantra_macros::req_test("defra.index.relation.composite-fk-lookup")]
fn several_parents_find_their_children_through_a_composite_fk_index() {
    expect(
        integration_test::scenario_id!(),
        r#"
            query {
                User {
                    name
                    devices { model }
                }
            }
        "#,
        "/data/User",
        json!({
            "User": [
                { "name": "Jane", "devices": [{ "model": "Walkman" }] },
                {
                    "name": "John",
                    "devices": [
                        { "model": "MacBook Pro" },
                        { "model": "PlayStation 5" },
                    ],
                },
            ],
        }),
    );
}

#[test]
#[mantra_macros::req_test("defra.index.relation.composite-fk-lookup")]
fn a_relation_filter_finds_its_parent_through_a_composite_fk_index() {
    expect(
        integration_test::scenario_id!(),
        r#"
            query {
                Device(filter: {owner: {name: {_eq: "John"}}}) {
                    model
                }
            }
        "#,
        "/data/Device",
        json!({
            "Device": [
                { "model": "MacBook Pro" },
                { "model": "PlayStation 5" },
            ],
        }),
    );
}

/// A library: an author's sole book is named by the author's FK, which leads a
/// composite unique index.
fn library() -> Vec<Actions> {
    vec![
        AddCollection {
            sdl: r#"
                type Book {
                    name: String
                    author: Author
                }
                type Author @index(includes: [{field: "_publishedID"}, {field: "age"}], unique: true) {
                    name: String
                    age: Int
                    published: Book @primary
                }
            "#
            .into(),
            ..Default::default()
        }
        .into(),
        doc("Book", "painted", json!({ "name": "Painted House" })),
        doc("Book", "thief", json!({ "name": "The Thief Lord" })),
        doc(
            "Author",
            "grisham",
            json!({ "name": "John Grisham", "age": 65, "_publishedID": m::r("painted") }),
        ),
        doc(
            "Author",
            "funke",
            json!({ "name": "Cornelia Funke", "age": 67, "_publishedID": m::r("thief") }),
        ),
    ]
}

#[test]
#[mantra_macros::req_test("defra.index.relation.composite-fk-lookup")]
fn a_child_holding_the_fk_is_found_through_a_composite_fk_index() {
    run(
        integration_test::scenario_id!(),
        library(),
        r#"
            query {
                Book {
                    name
                    author { name }
                }
            }
        "#,
        "/data/Book",
        json!({
            "Book": [
                { "name": "Painted House", "author": { "name": "John Grisham" } },
                { "name": "The Thief Lord", "author": { "name": "Cornelia Funke" } },
            ],
        }),
    );
}
