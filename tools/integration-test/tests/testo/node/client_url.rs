use integration_test::actions::{AddCollection, Request};
use integration_test::test_case::TestCase;
use integration_test::ClientType;
use serde_json::json;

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
        let root = tempfile::tempdir().unwrap();
        // An invalid identity would fail first if endpoint validation ran too late.
        let output = std::process::Command::new(integration_test::rust_binary())
            .arg("--rootdir")
            .arg(root.path())
            .args([
                "--url",
                endpoint,
                "client",
                "--identity",
                "not-a-key",
                "collection",
                "describe",
            ])
            .output()
            .unwrap();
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
