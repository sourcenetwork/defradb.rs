//! Collection names that clash with built-in GraphQL types are refused.

use integration_test::actions::{AddCollection, PatchCollection};
use integration_test::test_case::TestCase;
use integration_test::ClientType;

const RUST_CLIENTS: &[ClientType] = &[ClientType::InProcess, ClientType::RustHttp, ClientType::Cli];

fn refused_name(sdl: &str, name: &str) {
    TestCase {
        client_types: Some(RUST_CLIENTS),
        ..TestCase::from_actions(vec![AddCollection {
            sdl: sdl.into(),
            expected_error: Some(format!("schema type already exists. Name: {name}")),
            expected_http_status: Some(400),
            ..Default::default()
        }
        .into()])
    }
    .execute();
}

#[test]
#[mantra_macros::req_test("defra.collection_version.define.builtin_type_names")]
fn commit_collection_name_is_refused() {
    refused_name("type Commit { name: String }", "Commit");
}

#[test]
#[mantra_macros::req_test("defra.collection_version.define.builtin_type_names")]
fn scalar_collection_name_is_refused() {
    refused_name("type String { name: String }", "String");
}

#[test]
#[mantra_macros::req_test("defra.collection_version.define.builtin_type_names")]
fn lowercase_commit_fields_collection_name_is_refused() {
    refused_name("type commitFields { name: String }", "commitFields");
}

#[test]
#[mantra_macros::req_test("defra.collection_version.define.builtin_type_names")]
fn ordinary_collection_name_is_accepted() {
    TestCase {
        client_types: Some(RUST_CLIENTS),
        ..TestCase::from_actions(vec![AddCollection {
            sdl: "type Ordinary { name: String }".into(),
            ..Default::default()
        }
        .into()])
    }
    .execute();
}

#[test]
#[mantra_macros::req_test("defra.collection_version.define.builtin_type_names")]
fn renaming_a_placeholder_to_a_built_in_name_is_refused() {
    TestCase {
        client_types: Some(RUST_CLIENTS),
        ..TestCase::from_actions(vec![
            AddCollection {
                sdl: "type Users { name: String }".into(),
                ..Default::default()
            }
            .into(),
            PatchCollection {
                patch: r#"[{ "op": "replace", "path": "/Users/IsPlaceholder", "value": true }]"#
                    .into(),
                ..Default::default()
            }
            .into(),
            PatchCollection {
                patch: r#"[
                    { "op": "replace", "path": "/Users/Name", "value": "Commit" },
                    { "op": "replace", "path": "/Users/IsPlaceholder", "value": false }
                ]"#
                .into(),
                expected_error: Some("schema type already exists. Name: Commit".into()),
                ..Default::default()
            }
            .into(),
        ])
    }
    .execute();
}

#[test]
#[mantra_macros::req_test("defra.collection_version.define.builtin_type_names")]
fn making_a_built_in_named_placeholder_concrete_is_refused() {
    TestCase {
        client_types: Some(RUST_CLIENTS),
        ..TestCase::from_actions(vec![
            AddCollection {
                sdl: "type Users { name: String }".into(),
                ..Default::default()
            }
            .into(),
            PatchCollection {
                patch: r#"[{ "op": "replace", "path": "/Users/IsPlaceholder", "value": true }]"#
                    .into(),
                ..Default::default()
            }
            .into(),
            PatchCollection {
                patch: r#"[{ "op": "replace", "path": "/Users/Name", "value": "Commit" }]"#.into(),
                ..Default::default()
            }
            .into(),
            PatchCollection {
                patch: r#"[{ "op": "replace", "path": "/Commit/IsPlaceholder", "value": false }]"#
                    .into(),
                expected_error: Some("schema type already exists. Name: Commit".into()),
                ..Default::default()
            }
            .into(),
        ])
    }
    .execute();
}
