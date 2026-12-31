//! Collection names that clash with built-in GraphQL types are refused.

use integration_test::actions::{
    AddCollection, GetCollections, PatchCollection, Request, SetActiveCollectionVersion,
};
use integration_test::scenario::{captures, Common, Text};
use integration_test::test_case::TestCase;
use integration_test::{m, ClientType};
use serde_json::json;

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

/// The definition a version carries names its types, and the registered name
/// its lookups: a placeholder rename leaves them different. `Users` stays the
/// registered name here while the inactive version defines `String`.
#[test]
#[mantra_macros::req_test("defra.collection_version.define.builtin_type_names")]
fn activating_a_version_defining_a_built_in_name_is_refused() {
    let string_versions = |capture| GetCollections {
        collection_name: Some("String".into()),
        get_inactive: Some(true),
        expected_data: json!({
            "collections": [m::object(json!({ "Name": "String", "IsActive": false }))],
        }),
        common: Common {
            capture,
            ..Default::default()
        },
        ..Default::default()
    };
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
                    { "op": "replace", "path": "/Users/Name", "value": "String" },
                    { "op": "replace", "path": "/Users/IsPlaceholder", "value": false },
                    { "op": "replace", "path": "/Users/IsActive", "value": false }
                ]"#
                .into(),
                ..Default::default()
            }
            .into(),
            string_versions(captures([("renamed", "/collections/0/VersionID")])).into(),
            SetActiveCollectionVersion {
                version_id: Text::reference("renamed"),
                expected_error: Some("schema type already exists. Name: String".into()),
                ..Default::default()
            }
            .into(),
            string_versions(Default::default()).into(),
            Request {
                request: r#"{ __type(name: "String") { kind } }"#.into(),
                expected_data: json!({ "__type": { "kind": "SCALAR" } }),
                ..Default::default()
            }
            .into(),
        ])
    }
    .execute();
}
