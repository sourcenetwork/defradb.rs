//! `_version` renders a nested selection inside `links` and `heads` as
//! `_commits` does, and a commit's `signature` object (#4304).

use integration_test::actions::shared::KeyType;
use integration_test::actions::{AddCollection, AddDoc, NewNode, Request, UpdateDoc};
use integration_test::m;
use integration_test::scenario::{captures, Common, Text};
use integration_test::test_case::TestCase;
use serde_json::{json, Value};

/// `Users` with one document created as John, 21, then updated to 22,
/// queried under the scenario `id` with `version` as the `_version` selection.
fn created_then_updated(id: &'static str, version: &str, expected_version: Value) {
    TestCase {
        id,
        actions: vec![
            AddCollection {
                sdl: r#"
                    type Users {
                        name: String
                        age: Int
                    }
                "#
                .into(),
                ..Default::default()
            }
            .into(),
            AddDoc {
                collection: "Users".into(),
                doc_map: Some(json!({ "name": "John", "age": 21 })),
                common: Common {
                    capture: captures([("doc", "/docID")]),
                    ..Default::default()
                },
                ..Default::default()
            }
            .into(),
            UpdateDoc {
                collection: "Users".into(),
                doc_id: Text::reference("doc"),
                doc_map: json!({ "age": 22 }),
                expected_data: json!({}),
                ..Default::default()
            }
            .into(),
            Request {
                request: format!("query {{ Users {{ _version {version} }} }}").into(),
                expected_data: json!({ "Users": [{ "_version": expected_version }] }),
                ..Default::default()
            }
            .into(),
        ],
        ..Default::default()
    }
    .execute();
}

#[test]
#[mantra_macros::req_test("defra.query.simple.version.nested_selections")]
fn version_renders_selections_nested_in_heads_and_links() {
    created_then_updated(
        integration_test::scenario_id!(),
        r#"{
            height
            heads {
                height
                heads { height }
                links { fieldName }
            }
            links {
                fieldName
                heads { height }
            }
        }"#,
        json!([
            {
                "height": 2,
                "heads": [{
                    "height": 1,
                    "heads": [],
                    "links": m::unordered(json!([{ "fieldName": "age" }, { "fieldName": "name" }])),
                }],
                "links": [{ "fieldName": "age", "heads": [{ "height": 1 }] }],
            },
            {
                "height": 1,
                "heads": [],
                "links": m::unordered(json!([
                    { "fieldName": "age", "heads": [] },
                    { "fieldName": "name", "heads": [] },
                ])),
            },
        ]),
    );
}

#[test]
#[mantra_macros::req_test("defra.query.simple.version.nested_selections")]
fn version_filters_and_aliases_a_nested_selection_at_its_own_level() {
    created_then_updated(
        integration_test::scenario_id!(),
        r#"{
            height
            heads {
                ages: links(filter: {fieldName: {_eq: "age"}}) { fieldName }
                names: links(filter: {fieldName: {_eq: "name"}}) { field: fieldName }
            }
        }"#,
        json!([
            {
                "height": 2,
                "heads": [{
                    "ages": [{ "fieldName": "age" }],
                    "names": [{ "field": "name" }],
                }],
            },
            { "height": 1, "heads": [] },
        ]),
    );
}

#[test]
#[mantra_macros::req_test("defra.query.simple.version.nested_selections")]
fn version_renders_a_missing_nested_signature_as_null() {
    created_then_updated(
        integration_test::scenario_id!(),
        r#"{
            height
            heads {
                height
                signature { identity }
            }
            links {
                fieldName
                signature { identity }
            }
        }"#,
        json!([
            {
                "height": 2,
                "heads": [{
                    "height": 1,
                    "signature": null,
                }],
                "links": [{ "fieldName": "age", "signature": null }],
            },
            {
                "height": 1,
                "heads": [],
                "links": m::unordered(json!([
                    { "fieldName": "age", "signature": null },
                    { "fieldName": "name", "signature": null },
                ])),
            },
        ]),
    );
}

#[test]
#[mantra_macros::req_test("defra.query.simple.version.nested_selections")]
fn version_renders_the_commit_signature() {
    TestCase {
        id: integration_test::scenario_id!(),
        actions: vec![
            NewNode {
                enable_signing: true,
                key_type: Some(KeyType::Secp256k1),
                ..Default::default()
            }
            .into(),
            AddCollection {
                sdl: r#"
                    type Users {
                        name: String
                    }
                "#
                .into(),
                ..Default::default()
            }
            .into(),
            AddDoc {
                collection: "Users".into(),
                doc_map: Some(json!({ "name": "John" })),
                ..Default::default()
            }
            .into(),
            Request {
                request: r#"
                    query {
                        Users {
                            _version {
                                __typename
                                heads { __typename }
                                signature {
                                    __typename
                                    type
                                    identity
                                }
                            }
                        }
                    }
                "#
                .into(),
                expected_data: json!({
                    "Users": [{
                        "_version": [{
                            "__typename": "Commit",
                            "heads": [],
                            "signature": {
                                "__typename": "Signature",
                                "type": "ES256K",
                                "identity": m::nonempty_string(),
                            },
                        }],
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
#[mantra_macros::req_test("defra.query.simple.version.nested_selections")]
fn version_orders_a_nested_selection_and_names_its_type() {
    created_then_updated(
        integration_test::scenario_id!(),
        r#"{
            height
            heads {
                __typename
                asc: links(order: {cid: ASC}) { cid }
                desc: links(order: {cid: DESC}) { cid }
            }
        }"#,
        json!([
            {
                "height": 2,
                "heads": [{
                    "__typename": "Commit",
                    "asc": m::all(json!([
                        [
                            { "cid": m::all(json!([m::same("first"), m::unique("link")])) },
                            { "cid": m::all(json!([m::same("second"), m::unique("link")])) },
                        ],
                        m::sorted_strings("cid"),
                    ])),
                    "desc": [
                        { "cid": m::same("second") },
                        { "cid": m::same("first") },
                    ],
                }],
            },
            { "height": 1, "heads": [] },
        ]),
    );
}
