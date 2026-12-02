//! Existing field definition changes through schema patches.

use integration_test::actions::shared::{Lens, LensModule};
use integration_test::actions::{AddCollection, AddDoc, PatchCollection, Request, UpdateDoc};
use integration_test::scenario::{captures, Common, Text};
use integration_test::test_case::TestCase;
use integration_test::ClientType;
use serde_json::json;

const RUST_CLIENTS: &[ClientType] = &[ClientType::InProcess, ClientType::RustHttp, ClientType::Cli];

#[test]
#[mantra_macros::req_test("defra.collection_version.patch.field_migration")]
fn collection_version_update_rename_field_with_lens() {
    TestCase {
        id: integration_test::scenario_id!(),
        client_types: Some(RUST_CLIENTS),
        actions: vec![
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
            PatchCollection {
                patch: r#"
                    [
                        { "op": "replace", "path": "/Users/Fields/name/Name", "value": "fullName" }
                    ]
                "#
                .into(),
                lens: Some(Lens {
                    lenses: Some(vec![LensModule {
                        arguments: json!({ "src": "name", "dst": "fullName" }),
                        path: "bin/lenses/copy.wasm".into(),
                    }]),
                }),
                ..Default::default()
            }
            .into(),
            Request {
                request: r#"
                    query {
                        Users {
                            fullName
                        }
                    }
                "#
                .into(),
                expected_data: json!({ "Users": [{ "fullName": "John" }] }),
                ..Default::default()
            }
            .into(),
            Request {
                request: r#"
                    query {
                        Users {
                            name
                        }
                    }
                "#
                .into(),
                expected_error: Some(r#"Cannot query field "name" on type "Users"."#.into()),
                ..Default::default()
            }
            .into(),
        ],
        ..Default::default()
    }
    .execute();
}

#[test]
#[mantra_macros::req_test("defra.collection_version.patch.field_migration")]
fn collection_version_update_crdt_with_an_empty_lens() {
    TestCase {
        id: integration_test::scenario_id!(),
        client_types: Some(RUST_CLIENTS),
        actions: vec![
            users_with("age: Int").into(),
            AddDoc {
                collection: "Users".into(),
                doc_map: Some(json!({ "age": 40 })),
                common: Common {
                    capture: captures([("doc", "/docID")]),
                    ..Default::default()
                },
                ..Default::default()
            }
            .into(),
            PatchCollection {
                patch: r#"
                    [
                        { "op": "replace", "path": "/Users/Fields/age/Typ", "value": "pncounter" }
                    ]
                "#
                .into(),
                lens: Some(Lens {
                    lenses: Some(vec![]),
                }),
                ..Default::default()
            }
            .into(),
            ages(json!([{ "age": 40 }])).into(),
            // A counter adds what an update writes.
            UpdateDoc {
                collection: "Users".into(),
                doc_id: Text::reference("doc"),
                doc_map: json!({ "age": 5 }),
                expected_data: json!({}),
                ..Default::default()
            }
            .into(),
            ages(json!([{ "age": 45 }])).into(),
        ],
        ..Default::default()
    }
    .execute();
}

/// An empty lens converts nothing, so it cannot carry a value of one kind
/// into another.
#[test]
#[mantra_macros::req_test("defra.collection_version.patch.field_migration")]
fn collection_version_update_kind_with_an_empty_lens_is_refused() {
    TestCase {
        id: integration_test::scenario_id!(),
        client_types: Some(RUST_CLIENTS),
        actions: vec![
            users_with("age: Int").into(),
            AddDoc {
                collection: "Users".into(),
                doc_map: Some(json!({ "age": 40 })),
                ..Default::default()
            }
            .into(),
            PatchCollection {
                patch: r#"
                    [
                        { "op": "replace", "path": "/Users/Fields/age/Kind", "value": "String" }
                    ]
                "#
                .into(),
                lens: Some(Lens {
                    lenses: Some(vec![]),
                }),
                expected_error: Some(
                    "changing an existing field's kind requires a lens that converts its values; \
                     this lens is empty. Field: age"
                        .into(),
                ),
                ..Default::default()
            }
            .into(),
            ages(json!([{ "age": 40 }])).into(),
        ],
        ..Default::default()
    }
    .execute();
}

/// Documents that never set the field would read null from a non-nillable
/// one, so it stays nillable, as a field added to an existing collection must
/// be.
#[test]
#[mantra_macros::req_test("defra.collection_version.patch.field_migration")]
fn collection_version_update_making_a_field_non_nillable_is_refused() {
    TestCase {
        id: integration_test::scenario_id!(),
        client_types: Some(RUST_CLIENTS),
        actions: vec![
            users_with("name: String age: Int").into(),
            AddDoc {
                collection: "Users".into(),
                doc_map: Some(json!({ "name": "John" })),
                ..Default::default()
            }
            .into(),
            PatchCollection {
                patch: r#"
                    [
                        { "op": "replace", "path": "/Users/Fields/age/Kind", "value": "Int!" }
                    ]
                "#
                .into(),
                lens: Some(Lens {
                    lenses: Some(vec![LensModule {
                        arguments: json!({ "src": "age", "dst": "age" }),
                        path: "bin/lenses/copy.wasm".into(),
                    }]),
                }),
                expected_error: Some(
                    "making an existing nillable field non-nillable is not supported, since \
                     documents without a value would read null from it. Field: age"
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

/// An index names its fields by name, so renaming an indexed field is refused
/// by the index check; carrying the index along is not part of this change.
#[test]
#[mantra_macros::req_test("defra.collection_version.patch.field_migration")]
fn collection_version_update_renaming_an_indexed_field_is_refused() {
    TestCase {
        id: integration_test::scenario_id!(),
        client_types: Some(RUST_CLIENTS),
        actions: vec![
            users_with("name: String @index").into(),
            PatchCollection {
                patch: r#"
                    [
                        { "op": "replace", "path": "/Users/Fields/name/Name", "value": "fullName" }
                    ]
                "#
                .into(),
                lens: Some(Lens {
                    lenses: Some(vec![LensModule {
                        arguments: json!({ "src": "name", "dst": "fullName" }),
                        path: "bin/lenses/copy.wasm".into(),
                    }]),
                }),
                expected_error: Some(
                    "index 'Users_name_ASC' references field 'name' which does not exist in schema"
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

fn users_with(fields: &str) -> integration_test::actions::Actions {
    AddCollection {
        sdl: format!("type Users {{ {fields} }}").into(),
        ..Default::default()
    }
    .into()
}

fn ages(expected: serde_json::Value) -> integration_test::actions::Actions {
    Request {
        request: "query { Users { age } }".into(),
        expected_data: json!({ "Users": expected }),
        ..Default::default()
    }
    .into()
}

#[test]
#[mantra_macros::req_test("defra.collection_version.patch.field_migration")]
fn collection_version_update_existing_field_change_requires_lens() {
    TestCase {
        id: integration_test::scenario_id!(),
        client_types: Some(RUST_CLIENTS),
        actions: vec![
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
            PatchCollection {
                patch: r#"
                    [
                        { "op": "replace", "path": "/Users/Fields/name/Name", "value": "fullName" }
                    ]
                "#
                .into(),
                expected_error: Some(
                    "existing field changes require a lens migration. Field: fullName".into(),
                ),
                ..Default::default()
            }
            .into(),
        ],
        ..Default::default()
    }
    .execute();
}
