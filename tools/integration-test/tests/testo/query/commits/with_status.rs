//! `Commit.status`: a document composite says whether it deleted the document;
//! every other commit's status is null.

use integration_test::actions::{Actions, AddCollection, AddDoc, DeleteDoc, Request, UpdateDoc};
use integration_test::m;
use integration_test::scenario::{captures, Common, Text};
use integration_test::test_case::TestCase;
use serde_json::json;
use testo::action::ActionInstance;

type Action = ActionInstance<Actions>;

/// `Users`, with `sdl_directive` on the type, then one document created,
/// updated once and deleted.
fn created_updated_deleted(sdl_directive: &str) -> Vec<Action> {
    vec![
        AddCollection {
            sdl: format!(
                "type Users {sdl_directive} {{
                    name: String
                    age: Int
                }}"
            )
            .into(),
            ..Default::default()
        }
        .into(),
        AddDoc {
            collection: "Users".into(),
            doc_map: Some(json!({ "name": "John", "age": 21 })),
            common: Common {
                capture: captures([("doc0_0", "/docID")]),
                ..Default::default()
            },
            ..Default::default()
        }
        .into(),
        UpdateDoc {
            collection: "Users".into(),
            doc_id: Text::reference("doc0_0"),
            doc_map: json!({ "age": 22 }),
            expected_data: json!({}),
            ..Default::default()
        }
        .into(),
        DeleteDoc {
            collection: "Users".into(),
            doc_id: Text::reference("doc0_0"),
            expected_data: json!({ "deleted": true }),
            ..Default::default()
        }
        .into(),
    ]
}

#[test]
#[mantra_macros::req_test("defra.query.commits.status")]
fn status_marks_the_delete_composite_and_leaves_field_commits_null() {
    let mut actions = created_updated_deleted("");
    actions.push(
        Request {
            request: r#"
                query {
                    _commits {
                        fieldName
                        height
                        status
                        links {
                            fieldName
                            status
                        }
                        heads {
                            fieldName
                            status
                            links {
                                fieldName
                                status
                            }
                            heads {
                                status
                            }
                        }
                    }
                }
            "#
            .into(),
            expected_data: json!({
                "_commits": [
                    {
                        "fieldName": "_C",
                        "height": 3,
                        "status": "DELETED",
                        "links": [],
                        "heads": [{
                            "fieldName": "_C",
                            "status": "ACTIVE",
                            "links": [{ "fieldName": "age", "status": null }],
                            "heads": [{ "status": "ACTIVE" }],
                        }],
                    },
                    {
                        "fieldName": "_C",
                        "height": 2,
                        "status": "ACTIVE",
                        "links": [{ "fieldName": "age", "status": null }],
                        "heads": [{
                            "fieldName": "_C",
                            "status": "ACTIVE",
                            "links": [
                                { "fieldName": "age", "status": null },
                                { "fieldName": "name", "status": null },
                            ],
                            "heads": [],
                        }],
                    },
                    {
                        "fieldName": "_C",
                        "height": 1,
                        "status": "ACTIVE",
                        "links": [
                            { "fieldName": "age", "status": null },
                            { "fieldName": "name", "status": null },
                        ],
                        "heads": [],
                    },
                    {
                        "fieldName": "age",
                        "height": 2,
                        "status": null,
                        "links": [],
                        "heads": [{ "fieldName": "age", "status": null, "links": [], "heads": [] }],
                    },
                    {
                        "fieldName": "age",
                        "height": 1,
                        "status": null,
                        "links": [],
                        "heads": [],
                    },
                    {
                        "fieldName": "name",
                        "height": 1,
                        "status": null,
                        "links": [],
                        "heads": [],
                    },
                ],
            }),
            common: Common {
                unordered_documents: vec!["/data/_commits".into()],
                ..Default::default()
            },
            ..Default::default()
        }
        .into(),
    );
    TestCase {
        id: integration_test::scenario_id!(),
        actions,
        ..Default::default()
    }
    .execute();
}

#[test]
#[mantra_macros::req_test("defra.query.commits.status")]
fn commit_status_introspects_as_an_enum() {
    TestCase {
        id: integration_test::scenario_id!(),
        actions: vec![
            AddCollection {
                sdl: "type Users { name: String }".into(),
                ..Default::default()
            }
            .into(),
            Request {
                request: r#"
                    query {
                        commit: __type(name: "Commit") {
                            fields {
                                name
                                type {
                                    kind
                                    name
                                }
                            }
                        }
                        status: __type(name: "CommitStatus") {
                            kind
                            enumValues {
                                name
                            }
                        }
                    }
                "#
                .into(),
                expected_data: json!({
                    "commit": {
                        "fields": m::contains(json!([{
                            "name": "status",
                            "type": { "kind": "ENUM", "name": "CommitStatus" },
                        }])),
                    },
                    "status": {
                        "kind": "ENUM",
                        "enumValues": [{ "name": "ACTIVE" }, { "name": "DELETED" }],
                    },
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
#[mantra_macros::req_test("defra.query.commits.status")]
fn version_shows_each_composite_status() {
    let mut actions = created_updated_deleted("");
    actions.push(
        Request {
            request: r#"
                query {
                    Users(showDeleted: true) {
                        _deleted
                        _version {
                            height
                            status
                        }
                    }
                }
            "#
            .into(),
            expected_data: json!({
                "Users": [{
                    "_deleted": true,
                    "_version": [
                        { "height": 3, "status": "DELETED" },
                        { "height": 2, "status": "ACTIVE" },
                        { "height": 1, "status": "ACTIVE" },
                    ],
                }],
            }),
            ..Default::default()
        }
        .into(),
    );
    TestCase {
        id: integration_test::scenario_id!(),
        actions,
        ..Default::default()
    }
    .execute();
}

#[test]
#[mantra_macros::req_test("defra.query.commits.status")]
fn branchable_collection_commits_have_no_status() {
    let mut actions = created_updated_deleted("@branchable");
    actions.push(
        Request {
            request: r#"
                query {
                    _commits(filter: {fieldName: {_eq: null}}) {
                        height
                        status
                        links {
                            status
                        }
                    }
                }
            "#
            .into(),
            expected_data: json!({
                "_commits": [
                    { "height": 3, "status": null, "links": [{ "status": "DELETED" }] },
                    { "height": 2, "status": null, "links": [{ "status": "ACTIVE" }] },
                    { "height": 1, "status": null, "links": [{ "status": "ACTIVE" }] },
                ],
            }),
            common: Common {
                unordered_documents: vec!["/data/_commits".into()],
                ..Default::default()
            },
            ..Default::default()
        }
        .into(),
    );
    TestCase {
        id: integration_test::scenario_id!(),
        actions,
        ..Default::default()
    }
    .execute();
}
