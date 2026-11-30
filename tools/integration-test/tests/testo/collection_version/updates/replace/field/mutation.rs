//! Existing field definition changes through schema patches.

use integration_test::actions::shared::{Lens, LensModule};
use integration_test::actions::{AddCollection, AddDoc, PatchCollection, Request};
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
fn collection_version_update_kind_and_crdt_with_lens() {
    TestCase {
        id: integration_test::scenario_id!(),
        client_types: Some(RUST_CLIENTS),
        actions: vec![
            AddCollection {
                sdl: r#"
                    type Users {
                        age: Int
                    }
                "#
                .into(),
                ..Default::default()
            }
            .into(),
            AddDoc {
                collection: "Users".into(),
                doc_map: Some(json!({ "age": 40 })),
                ..Default::default()
            }
            .into(),
            PatchCollection {
                patch: r#"
                    [
                        { "op": "replace", "path": "/Users/Fields/age/Kind", "value": "Int!" },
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
            Request {
                request: r#"
                    query {
                        Users {
                            age
                        }
                    }
                "#
                .into(),
                expected_data: json!({ "Users": [{ "age": 40 }] }),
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
