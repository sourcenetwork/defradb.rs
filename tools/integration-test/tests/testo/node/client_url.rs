use integration_test::actions::{AddCollection, Request};
use integration_test::scenario::identity::private_key_hex;
use integration_test::test_case::{State, TestCase};
use integration_test::ClientType;
use serde_json::json;
use testo::prelude::Multiplier;

fn client(url: &str, args: &[&str]) -> std::process::Output {
    let root = tempfile::tempdir().unwrap();
    std::process::Command::new(integration_test::rust_binary())
        .arg("--rootdir")
        .arg(root.path())
        .args(["--url", url, "client"])
        .args(args)
        .output()
        .unwrap()
}

#[test]
#[mantra_macros::req_test("defra.cli.client.url")]
fn client_commands_accept_http_urls() {
    TestCase {
        id: integration_test::scenario_id!(),
        client_types: Some(&[ClientType::Cli]),
        actions: vec![
            AddCollection {
                sdl: "type User { name: String }".into(),
                ..Default::default()
            }
            .into(),
            Request {
                request: "{ User { name } }".into(),
                expected_data: json!({"User": []}),
                ..Default::default()
            }
            .into(),
        ],
        ..Default::default()
    }
    .execute();
}

#[test]
#[mantra_macros::req_test("defra.cli.client.url")]
fn every_spelling_of_a_node_url_reaches_the_node_with_a_valid_token() {
    let state = testo::action::execute(
        State::default(),
        &ClientType::RustHttp.apply(&[AddCollection {
            sdl: "type User { name: String }".into(),
            ..Default::default()
        }
        .into()]),
    );
    let url = state.url_on("db").unwrap();
    let address = url.strip_prefix("http://").unwrap();
    for endpoint in [
        url.clone(),
        format!("{url}/"),
        format!("http:{address}"),
        format!("http:/{address}"),
        address.to_owned(),
    ] {
        let output = client(
            &endpoint,
            &[
                "--identity",
                &private_key_hex(1),
                "query",
                "{ User { name } }",
            ],
        );
        let error = String::from_utf8_lossy(&output.stderr);
        assert!(output.status.success(), "{endpoint}: {error}");
        let answer: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
        assert_eq!(
            answer.get("data").unwrap_or(&answer),
            &json!({"User": []}),
            "{endpoint}"
        );
    }
}

#[test]
#[mantra_macros::req_test("defra.cli.client.view_sources")]
fn view_add_refuses_competing_sources_before_io() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("definition");
    let file = file.to_str().unwrap();
    for exists in [false, true] {
        if exists {
            std::fs::write(file, "other definition").unwrap();
        }
        for (inline, from_file, other) in [
            ("--query", "--query-file", "--sdl"),
            ("--sdl", "--sdl-file", "--query-file"),
        ] {
            let output = client(
                "http://127.0.0.1:0",
                &[
                    "view", "add", inline, "inline", from_file, file, other, file,
                ],
            );
            let error = String::from_utf8_lossy(&output.stderr);
            assert_eq!(output.status.code(), Some(2), "{error}");
            assert!(
                error.contains("cannot be used with")
                    && error.contains(inline)
                    && error.contains(from_file),
                "{error}"
            );
        }
    }
}

#[test]
#[mantra_macros::req_test("defra.cli.client.view_sources")]
fn view_add_accepts_a_file_for_either_component() {
    let state = testo::action::execute(
        State::default(),
        &ClientType::RustHttp.apply(&[AddCollection {
            sdl: "type User { name: String }".into(),
            ..Default::default()
        }
        .into()]),
    );
    let url = state.url_on("db").unwrap();
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("definition");
    let file = file.to_str().unwrap();
    let query = "User { name }";
    let sdl = "type InlineSchema { name: String }";
    for (name, contents, [flag1, value1, flag2, value2]) in [
        ("InlineSchema", query, ["--query-file", file, "--sdl", sdl]),
        (
            "FileSchema",
            "type FileSchema { name: String }",
            ["--query", query, "--sdl-file", file],
        ),
    ] {
        std::fs::write(file, contents).unwrap();
        let output = client(&url, &["view", "add", flag1, value1, flag2, value2]);
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        let result: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
        assert_eq!(result[0]["Name"], name);
    }
}
#[test]
#[mantra_macros::req_test("defra.cli.client.url")]
fn a_managed_peer_identity_is_refused_over_remote_http() {
    // An invalid identity would fail first if the endpoint were checked too late.
    let output = client(
        "http://192.0.2.1:9185",
        &[
            "p2p",
            "manage",
            "collection",
            "list",
            "--target",
            "not-a-peer",
            "--identity",
            "not-a-key",
        ],
    );
    assert!(!output.status.success());
    let error = String::from_utf8(output.stderr).unwrap();
    assert!(
        error.contains("identity requires HTTPS outside loopback"),
        "{error}"
    );
}

#[test]
#[mantra_macros::req_test("defra.cli.client.url")]
fn a_named_identity_is_refused_over_remote_http() {
    // A missing name would fail first if the endpoint were checked too late.
    let output = client(
        "http://192.0.2.1:9185",
        &["--identity-name", "missing", "collection", "describe"],
    );
    assert!(!output.status.success());
    let error = String::from_utf8(output.stderr).unwrap();
    assert!(
        error.contains("identity requires HTTPS outside loopback"),
        "{error}"
    );
}

#[test]
#[mantra_macros::req_test("defra.cli.client.url")]
fn unsupported_schemes_are_refused_before_authentication() {
    for endpoint in [
        "htps://127.0.0.1:9",
        "ftp://127.0.0.1:9",
        "http://",
        "https://",
        "mailto:someone@example.com",
        "file:/tmp/node",
        "http://127.0.0.1:9?x=1",
        "http://127.0.0.1:9#fragment",
        "127.0.0.1:9?x=1",
        "[::1]:9#fragment",
        "http://192.0.2.1:9185",
        "http://localhost.example:9185",
        "https://user:private-value@localhost:9185",
    ] {
        // An invalid identity would fail first if endpoint validation ran too late.
        let output = client(
            endpoint,
            &["--identity", "not-a-key", "collection", "describe"],
        );
        assert!(!output.status.success());
        let error = String::from_utf8(output.stderr).unwrap();
        assert!(error.contains("invalid URL"), "{endpoint}: {error}");
        if endpoint.contains("private-value") {
            assert!(error.contains("endpoint credentials are not allowed"));
            assert!(!error.contains("private-value"));
        }
        if endpoint.contains("192.0.2.1") || endpoint.contains("localhost.example") {
            assert!(
                error.contains("identity requires HTTPS outside loopback"),
                "{error}"
            );
        }
        if let Some((scheme, rest)) = endpoint.split_once("://") {
            if !rest.is_empty() && !matches!(scheme, "http" | "https") {
                assert!(
                    error.contains(&format!("unsupported URL scheme '{scheme}'")),
                    "{error}"
                );
            }
        }
        if endpoint.starts_with("mailto:") || endpoint.starts_with("file:") {
            let scheme = endpoint.split_once(':').unwrap().0;
            assert!(
                error.contains(&format!("unsupported URL scheme '{scheme}'")),
                "{error}"
            );
        }
        if endpoint.contains(['?', '#']) {
            assert!(
                error.contains("query and fragment are not allowed in the endpoint"),
                "{error}"
            );
        }
        assert!(!error.contains("invalid identity"), "{error}");
    }
}
