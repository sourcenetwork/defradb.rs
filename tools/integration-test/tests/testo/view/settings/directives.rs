//! The three local view settings set by directive, and refused when invalid.

use integration_test::actions::{AddCollection, AddView, GetCollections};
use integration_test::m;
use integration_test::test_case::TestCase;
use integration_test::ClientType;
use serde_json::json;

const RUST_CLIENTS: &[ClientType] = &[ClientType::InProcess, ClientType::RustHttp, ClientType::Cli];

fn user() -> AddCollection {
    AddCollection {
        sdl: "type User { name: String }".into(),
        ..Default::default()
    }
}

fn add_view(sdl: &str, expected_error: Option<&str>) -> AddView {
    AddView {
        query: "User { name }".into(),
        sdl: sdl.to_string().into(),
        expected_error: expected_error.map(str::to_string),
        ..Default::default()
    }
}

#[test]
#[mantra_macros::req_test("defra.view.settings.set")]
fn directives_set_the_view_settings() {
    TestCase {
        id: integration_test::scenario_id!(),
        client_types: Some(RUST_CLIENTS),
        actions: vec![
            user().into(),
            add_view(
                "type UserView @storage(mode: OnDemand) @headMerge(mode: ReExecute) \
                 @sourceRetention(mode: PreserveHistory) { name: String }",
                None,
            )
            .into(),
            GetCollections {
                collection_name: Some("UserView".into()),
                expected_data: json!({"collections": [m::object(json!({
                    "Name": "UserView",
                    "ViewStorage": "OnDemand",
                    "ViewHeadMerge": "ReExecute",
                    "ViewSourceRetention": "PreserveHistory",
                }))]}),
                ..Default::default()
            }
            .into(),
        ],
        ..Default::default()
    }
    .execute();
}

#[test]
#[mantra_macros::req_test("defra.view.settings.set")]
#[mantra_macros::req_test("defra.view.settings.storage.wire")]
fn a_view_without_directives_gets_the_defaults() {
    TestCase {
        id: integration_test::scenario_id!(),
        client_types: Some(RUST_CLIENTS),
        actions: vec![
            user().into(),
            add_view("type UserView { name: String }", None).into(),
            GetCollections {
                collection_name: Some("UserView".into()),
                expected_data: json!({"collections": [m::object(json!({
                    "ViewStorage": "Materialized",
                    "ViewHeadMerge": "Off",
                    "ViewSourceRetention": "NoHistory",
                }))]}),
                ..Default::default()
            }
            .into(),
            GetCollections {
                collection_name: Some("User".into()),
                expected_data: json!({"collections": [m::object(json!({
                    "ViewStorage": "Materialized",
                }))]}),
                ..Default::default()
            }
            .into(),
        ],
        ..Default::default()
    }
    .execute();
}

fn refused(sdl: &str, error: &str) {
    TestCase {
        id: integration_test::scenario_id!(),
        client_types: Some(RUST_CLIENTS),
        actions: vec![
            user().into(),
            add_view(sdl, Some(error)).into(),
            GetCollections {
                collection_name: Some("UserView".into()),
                expected_data: json!({"collections": []}),
                ..Default::default()
            }
            .into(),
        ],
        ..Default::default()
    }
    .execute();
}

#[test]
#[mantra_macros::req_test("defra.view.settings.directive_refusals")]
fn an_unknown_storage_mode_is_refused() {
    refused(
        "type UserView @storage(mode: Cached) { name: String }",
        "view SDL parse error: invalid @storage mode 'Cached': expected one of OnDemand, MaterializedPerPull, Materialized",
    );
}

#[test]
#[mantra_macros::req_test("defra.view.settings.directive_refusals")]
fn an_unknown_head_merge_mode_is_refused() {
    refused(
        "type UserView @headMerge(mode: Always) { name: String }",
        "view SDL parse error: invalid @headMerge mode 'Always': expected one of Off, ReExecute",
    );
}

#[test]
#[mantra_macros::req_test("defra.view.settings.directive_refusals")]
fn an_unknown_source_retention_mode_is_refused() {
    refused(
        "type UserView @sourceRetention(mode: All) { name: String }",
        "view SDL parse error: invalid @sourceRetention mode 'All': expected one of PreserveHistory, NoHistory",
    );
}

#[test]
#[mantra_macros::req_test("defra.view.settings.directive_refusals")]
fn a_directive_without_a_mode_is_refused() {
    refused(
        "type UserView @storage { name: String }",
        "view SDL parse error: @storage directive requires a 'mode' argument",
    );
}

#[test]
#[mantra_macros::req_test("defra.view.settings.directive_refusals")]
fn materialized_is_refused_in_favour_of_storage() {
    refused(
        "type UserView @materialized(if: false) { name: String }",
        "view SDL parse error: @materialized is replaced by @storage: use @storage(mode: Materialized) or @storage(mode: OnDemand). Collection: UserView",
    );
}

#[test]
#[mantra_macros::req_test("defra.view.settings.directive_refusals")]
fn a_setting_on_a_collection_is_refused() {
    TestCase {
        id: integration_test::scenario_id!(),
        client_types: Some(RUST_CLIENTS),
        actions: vec![
            AddCollection {
                sdl: "type User @headMerge(mode: Off) { name: String }".into(),
                expected_error: Some(
                    "@headMerge is only allowed on a view. Collection: User".into(),
                ),
                ..Default::default()
            }
            .into(),
            GetCollections {
                expected_data: json!({"collections": []}),
                ..Default::default()
            }
            .into(),
        ],
        ..Default::default()
    }
    .execute();
}

/// `sdl generate` reads files and starts no node, so no scenario covers it.
#[test]
#[mantra_macros::req_test("defra.view.settings.set")]
fn sdl_generate_takes_the_directives() {
    let dir = tempfile::tempdir().unwrap();
    let generate = |name: &str, sdl: &str| {
        let input = dir.path().join(name);
        std::fs::write(&input, sdl).unwrap();
        let output = integration_test::cli_command(integration_test::rust_binary())
            .args(["sdl", "generate", input.to_str().unwrap(), "-o", "-"])
            .output()
            .expect("run defradb");
        assert!(
            output.status.success(),
            "sdl generate failed: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        String::from_utf8(output.stdout).unwrap()
    };
    let with = generate(
        "with.graphql",
        "type UserView @storage(mode: OnDemand) @headMerge(mode: Off) @sourceRetention(mode: NoHistory) { name: String }",
    );
    assert!(with.contains("type UserView"));
    assert_eq!(
        with,
        generate("without.graphql", "type UserView { name: String }")
    );
}
