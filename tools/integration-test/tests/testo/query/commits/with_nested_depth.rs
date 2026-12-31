//! A commit nested in `links` or `heads` resolves at any depth and carries
//! its own `signature`, in `_commits` and `_version` alike (#4406).

use integration_test::actions::shared::KeyType;
use integration_test::actions::{Actions, AddCollection, AddDoc, NewNode, Request, UpdateDoc};
use integration_test::m;
use integration_test::scenario::{captures, Common, Text};
use integration_test::test_case::TestCase;
use serde_json::{json, Value};
use testo::action::ActionInstance;

/// The newest composite commit of the one document.
const NEWEST_COMPOSITE: &str =
    r#"_commits(filter: {fieldName: {_eq: "_C"}}, order: {height: DESC}, limit: 1)"#;

/// `Users` with one document created at age 21 and updated to 22, 23 and 24,
/// so its composite commits run from height 1 to 4, then `request`.
fn updated_three_times(id: &'static str, signing: bool, request: &str, expected: Value) {
    let mut actions: Vec<ActionInstance<Actions>> = Vec::new();
    if signing {
        actions.push(
            NewNode {
                enable_signing: true,
                key_type: Some(KeyType::Secp256k1),
                ..Default::default()
            }
            .into(),
        );
    }
    actions.push(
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
    );
    actions.push(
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
    );
    for age in [22, 23, 24] {
        actions.push(
            UpdateDoc {
                collection: "Users".into(),
                doc_id: Text::reference("doc"),
                doc_map: json!({ "age": age }),
                expected_data: json!({}),
                ..Default::default()
            }
            .into(),
        );
    }
    actions.push(
        Request {
            request: request.to_string().into(),
            expected_data: expected,
            ..Default::default()
        }
        .into(),
    );
    TestCase {
        id,
        actions,
        ..Default::default()
    }
    .execute();
}

#[test]
#[mantra_macros::req_test("defra.query.commits.nested_depth")]
fn commits_resolve_heads_three_levels_down() {
    updated_three_times(
        integration_test::scenario_id!(),
        false,
        &format!(
            "query {{ {NEWEST_COMPOSITE} {{
                height
                heads {{ height }}
                deep: heads {{ heads {{ heads {{ height fieldName }} }} }}
            }} }}"
        ),
        json!({
            "_commits": [{
                "height": 4,
                "heads": [{ "height": 3 }],
                "deep": [{ "heads": [{ "heads": [{ "height": 1, "fieldName": "_C" }] }] }],
            }],
        }),
    );
}

#[test]
#[mantra_macros::req_test("defra.query.commits.nested_depth")]
fn version_resolves_heads_three_levels_down() {
    updated_three_times(
        integration_test::scenario_id!(),
        false,
        "query { Users { _version {
            height
            heads { height heads { height heads { height } } }
        } } }",
        json!({
            "Users": [{
                "_version": [
                    {
                        "height": 4,
                        "heads": [{ "height": 3, "heads": [{ "height": 2, "heads": [{ "height": 1 }] }] }],
                    },
                    {
                        "height": 3,
                        "heads": [{ "height": 2, "heads": [{ "height": 1, "heads": [] }] }],
                    },
                    { "height": 2, "heads": [{ "height": 1, "heads": [] }] },
                    { "height": 1, "heads": [] },
                ],
            }],
        }),
    );
}

#[test]
#[mantra_macros::req_test("defra.query.commits.nested_depth")]
fn nested_commits_carry_their_signature() {
    let signature = || json!({ "type": "ES256K", "identity": m::nonempty_string() });
    updated_three_times(
        integration_test::scenario_id!(),
        true,
        &format!(
            "query {{
                {NEWEST_COMPOSITE} {{
                    heads {{ signature {{ type identity }} heads {{ signature {{ type identity }} }} }}
                    links {{ fieldName signature {{ type identity }} }}
                }}
                Users {{ _version {{ height heads {{ signature {{ type identity }} }} }} }}
            }}"
        ),
        json!({
            "_commits": [{
                "heads": [{ "signature": signature(), "heads": [{ "signature": signature() }] }],
                // A field commit is signed only at height 1, so the update's `age` commit is not.
                "links": [{ "fieldName": "age", "signature": null }],
            }],
            "Users": [{
                "_version": [
                    { "height": 4, "heads": [{ "signature": signature() }] },
                    { "height": 3, "heads": [{ "signature": signature() }] },
                    { "height": 2, "heads": [{ "signature": signature() }] },
                    { "height": 1, "heads": [] },
                ],
            }],
        }),
    );
}

#[test]
#[mantra_macros::req_test("defra.query.commits.nested_depth")]
fn commits_nested_selections_keep_their_order_filter_and_typename() {
    updated_three_times(
        integration_test::scenario_id!(),
        false,
        r#"query {
            genesis: _commits(filter: {fieldName: {_eq: "_C"}}, order: {height: ASC}, limit: 1) {
                links(order: {fieldName: DESC}) { fieldName __typename }
                ageOnly: links(filter: {fieldName: {_eq: "age"}}) { fieldName }
            }
            newest: _commits(filter: {fieldName: {_eq: "_C"}}, order: {height: DESC}, limit: 1) {
                heads { __typename height }
            }
        }"#,
        json!({
            "genesis": [{
                "links": [
                    { "fieldName": "name", "__typename": "Commit" },
                    { "fieldName": "age", "__typename": "Commit" },
                ],
                "ageOnly": [{ "fieldName": "age" }],
            }],
            "newest": [{ "heads": [{ "__typename": "Commit", "height": 3 }] }],
        }),
    );
}

#[test]
#[mantra_macros::req_test("defra.query.commits.nested_depth")]
fn nested_commit_filter_keeps_what_the_commits_filter_keeps() {
    TestCase {
        id: integration_test::scenario_id!(),
        actions: vec![
            AddCollection {
                sdl: "type Users @branchable { title: String }".into(),
                ..Default::default()
            }
            .into(),
            AddDoc {
                collection: "Users".into(),
                doc_map: Some(json!({ "title": "Dune" })),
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
                doc_map: json!({ "title": "Emma" }),
                expected_data: json!({}),
                ..Default::default()
            }
            .into(),
            // A collection commit's `fieldName` is null, and so is its head's.
            Request {
                request: r#"query {
                    collection: _commits(filter: {fieldName: {_eq: null}}, order: {height: DESC}, limit: 1) {
                        height
                        neq: heads(filter: {fieldName: {_neq: "title"}}) { height fieldName }
                        nin: heads(filter: {fieldName: {_nin: ["title"]}}) { height fieldName }
                        unnamed: heads(filter: {fieldName: {_eq: null}}) { height fieldName }
                        titled: heads(filter: {fieldName: {_eq: "title"}}) { height fieldName }
                    }
                    title: _commits(filter: {fieldName: {_eq: "title"}}, order: {height: DESC}, limit: 1) {
                        neq: heads(filter: {fieldName: {_neq: "title"}}) { height fieldName }
                        titled: heads(filter: {fieldName: {_eq: "title"}}) { height fieldName }
                    }
                }"#
                .into(),
                expected_data: json!({
                    "collection": [{
                        "height": 2,
                        "neq": [{ "height": 1, "fieldName": null }],
                        "nin": [{ "height": 1, "fieldName": null }],
                        "unnamed": [{ "height": 1, "fieldName": null }],
                        "titled": [],
                    }],
                    "title": [{ "neq": [], "titled": [{ "height": 1, "fieldName": "title" }] }],
                }),
                ..Default::default()
            }
            .into(),
        ],
        ..Default::default()
    }
    .execute();
}
