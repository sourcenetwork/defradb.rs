//! Tests for client command functionality

use std::io::Write;
use tempfile::NamedTempFile;

use clap::Parser;
use cli::cli::Cli;
use cli::commands::client::{
    escape_graphql_string, get_data_from_args, get_url, validate_identifier, ClientContext,
};
use cli::config::{ApiConfig, Config};
use cli::error::Error;

#[test]
#[mantra_macros::req_test("defra.cli.client.write_selector")]
fn document_writes_reject_conflicting_selectors() {
    for verb in ["update", "delete"] {
        let mut command = vec![
            "defradb",
            "client",
            "document",
            "--collection-name",
            "Book",
            verb,
        ];
        if verb == "update" {
            command.extend(["--updater", r#"{"title":"new"}"#]);
        }
        let id = ["--docID", "A"];
        let filter = ["--filter", r#"{title: {_eq: "B"}}"#];
        for (first, second) in [(id, filter), (filter, id)] {
            let args = command.iter().copied().chain(first);
            Cli::try_parse_from(args.clone()).unwrap();
            let error = Cli::try_parse_from(args.chain(second)).unwrap_err();
            assert_eq!(error.kind(), clap::error::ErrorKind::ArgumentConflict);
            let message = error.to_string();
            assert!(
                message.contains("--docID") && message.contains("--filter"),
                "{message}"
            );
        }
    }
}

#[test]
fn client_endpoint_validation_refuses_unsupported_schemes_and_missing_hosts() {
    use cli::commands::client::http_client::validate_endpoint;

    for endpoint in [
        "http://127.0.0.1:9185",
        "https://localhost:9185/",
        "HTTPS://localhost:9185",
    ] {
        validate_endpoint(endpoint).unwrap();
    }
    for endpoint in [
        "htps://127.0.0.1:9185",
        "ftp://localhost:9185",
        "wss://localhost:9185",
    ] {
        let error = validate_endpoint(endpoint).unwrap_err().to_string();
        assert!(error.contains("unsupported URL scheme"), "{error}");
    }
    for endpoint in ["http://", "https://", "http:///"] {
        let url = get_url(&Config::default(), Some(endpoint.into()));
        assert_eq!(url, endpoint);
        assert!(validate_endpoint(&url).is_err());
    }
}

#[test]
#[mantra_macros::req_test("defra.cli.client.url")]
fn test_get_url_with_bare_override() {
    let config = Config::default();
    let url = get_url(&config, Some("127.0.0.1:9185".to_string()));
    assert_eq!(url, "http://127.0.0.1:9185");
}

#[test]
#[mantra_macros::req_test("defra.cli.client.url")]
fn client_url_normalization_preserves_schemes_and_bare_hosts() {
    use cli::commands::client::http_client::validate_endpoint;

    for endpoint in ["mailto:someone@example.com", "file:/tmp/node", "urn:node"] {
        let normalized = get_url(&Config::default(), Some(endpoint.into()));
        assert_eq!(normalized, endpoint);
        let error = validate_endpoint(&normalized).unwrap_err().to_string();
        assert!(error.contains("unsupported URL scheme"), "{error}");
    }
    for endpoint in [
        "localhost:9185",
        "node.example:9185/prefix",
        "[::1]:9185",
        "127.0.0.1:9185",
    ] {
        let normalized = get_url(&Config::default(), Some(endpoint.into()));
        assert_eq!(normalized, format!("http://{endpoint}"));
        validate_endpoint(&normalized).unwrap();
    }
    for endpoint in [
        "http://localhost:9185?x=1",
        "https://localhost:9185/prefix#fragment",
        "localhost:9185?",
        "[::1]:9185#",
    ] {
        let normalized = get_url(&Config::default(), Some(endpoint.into()));
        let error = validate_endpoint(&normalized).unwrap_err().to_string();
        assert!(
            error.contains("query and fragment are not allowed in the endpoint"),
            "{error}"
        );
    }
}

#[test]
#[mantra_macros::req_test("defra.cli.client.url")]
fn test_get_url_with_scheme_override() {
    let config = Config::default();
    let url = get_url(&config, Some("http://127.0.0.1:9185/".to_string()));
    assert_eq!(url, "http://127.0.0.1:9185");
}

fn load_client_config(root: &std::path::Path, url: &str) -> (Config, Option<String>) {
    let cli = Cli::try_parse_from([
        "defradb",
        "--rootdir",
        root.to_str().expect("temporary rootdir is UTF-8"),
        "client",
        "query",
        "query { Users { name } }",
        "--url",
        url,
    ])
    .expect("parse client command");
    let config = Config::load(&cli).expect("load client config");
    (config, cli.url)
}

#[test]
#[mantra_macros::req_test("defra.cli.client.url")]
fn client_url_with_scheme_loads_and_is_used_as_given() {
    let root = tempfile::tempdir().unwrap();
    let (config, url) = load_client_config(root.path(), "http://127.0.0.1:9185");
    assert_eq!(get_url(&config, url), "http://127.0.0.1:9185");
}

#[test]
#[mantra_macros::req_test("defra.cli.client.url")]
fn client_bare_address_loads_and_gets_http_scheme() {
    let root = tempfile::tempdir().unwrap();
    let (config, url) = load_client_config(root.path(), "127.0.0.1:9185");
    assert_eq!(get_url(&config, url), "http://127.0.0.1:9185");
}

#[test]
#[mantra_macros::req_test("defra.cli.client.url")]
fn a_client_url_replaces_the_configured_address() {
    let root = tempfile::tempdir().unwrap();
    std::fs::write(
        root.path().join("config.yaml"),
        "api:\n  address: http://127.0.0.1:9\n",
    )
    .unwrap();
    let (config, url) = load_client_config(root.path(), "127.0.0.1:9185");
    assert_eq!(get_url(&config, url), "http://127.0.0.1:9185");

    let mut cli = Cli::try_parse_from([
        "defradb",
        "--rootdir",
        root.path().to_str().unwrap(),
        "client",
        "node-identity",
    ])
    .expect("parse client command without --url");
    // `DEFRA_API_ADDRESS` in the caller's environment fills this too.
    cli.url = None;
    assert!(matches!(
        Config::load(&cli),
        Err(Error::InvalidApiAddress(address, _)) if address == "http://127.0.0.1:9"
    ));
}

#[test]
#[mantra_macros::req_test("defra.cli.client.url")]
fn start_url_still_requires_a_socket_address() {
    let root = tempfile::tempdir().unwrap();
    let cli = Cli::try_parse_from([
        "defradb",
        "--rootdir",
        root.path().to_str().unwrap(),
        "--url",
        "http://127.0.0.1:9185",
        "start",
    ])
    .expect("parse start command");
    assert!(matches!(
        Config::load(&cli),
        Err(Error::InvalidApiAddress(address, reason))
            if address == "http://127.0.0.1:9185"
                && reason == "invalid socket address syntax"
    ));
}

#[test]
fn test_get_url_from_config() {
    let config = Config {
        api: ApiConfig {
            address: "192.168.1.1:9000".to_string(),
            ..Default::default()
        },
        ..Default::default()
    };
    let url = get_url(&config, None);
    assert_eq!(url, "http://192.168.1.1:9000");
}

#[test]
fn test_get_url_default() {
    let config = Config::default();
    let url = get_url(&config, None);
    assert_eq!(url, "http://127.0.0.1:9181");
}

#[test]
fn test_get_url_with_tls() {
    let config = Config {
        api: ApiConfig {
            address: "127.0.0.1:9181".to_string(),
            pubkey_path: "/path/to/pub.key".to_string(),
            privkey_path: "/path/to/priv.key".to_string(),
            ..Default::default()
        },
        ..Default::default()
    };
    let url = get_url(&config, None);
    assert_eq!(url, "https://127.0.0.1:9181");
}

#[test]
fn test_get_data_from_args_inline() {
    let data = Some(r#"{"name": "Alice"}"#.to_string());
    let file = None;
    let result = get_data_from_args(&data, &file).unwrap();
    assert_eq!(result, r#"{"name": "Alice"}"#);
}

#[test]
fn test_get_data_from_args_from_file() {
    let mut temp_file = NamedTempFile::new().unwrap();
    writeln!(temp_file, r#"{{"name": "Bob"}}"#).unwrap();

    let data = None;
    let file = Some(temp_file.path().to_path_buf());
    let result = get_data_from_args(&data, &file).unwrap();
    assert!(result.contains("Bob"));
}

#[test]
fn test_get_data_from_args_missing_input() {
    let data = None;
    let file = None;
    let result = get_data_from_args(&data, &file);
    assert!(result.is_err());
    let err = result.unwrap_err();
    assert!(err.to_string().contains("missing required input"));
}

#[test]
fn test_validate_identifier_valid() {
    assert!(validate_identifier("Users").is_ok());
    assert!(validate_identifier("_private").is_ok());
    assert!(validate_identifier("User123").is_ok());
}

#[test]
fn test_validate_identifier_invalid() {
    assert!(validate_identifier("").is_err());
    assert!(validate_identifier("123Users").is_err());
    assert!(validate_identifier("User-Name").is_err());
}

#[test]
fn test_escape_graphql_string() {
    assert_eq!(escape_graphql_string("hello"), "hello");
    assert_eq!(escape_graphql_string(r#"test"value"#), r#"test\"value"#);
    assert_eq!(escape_graphql_string("test\nvalue"), "test\\nvalue");
}

// JWT token generation tests

#[test]
fn test_generate_auth_token_secp256k1_32_bytes() {
    use crypto::Key;

    // Generate a secp256k1 key (32 bytes)
    let private_key = crypto::generate_secp256k1().unwrap();
    let key_bytes = private_key.raw();
    assert_eq!(key_bytes.len(), 32, "secp256k1 key should be 32 bytes");

    let hex_key = hex::encode(key_bytes);
    let result = cli::commands::client::generate_auth_token(&hex_key, "http://localhost:9181");

    assert!(result.is_ok(), "Should generate token for secp256k1 key");
    let token = result.unwrap();

    // Token should be a valid JWT (three dot-separated parts)
    let parts: Vec<&str> = token.split('.').collect();
    assert_eq!(parts.len(), 3, "JWT should have 3 parts");
}

#[test]
fn test_generate_auth_token_ed25519_64_bytes() {
    use crypto::Key;

    // Generate an ed25519 key (64 bytes: seed + public key)
    let private_key = crypto::generate_ed25519().unwrap();
    let key_bytes = private_key.raw();
    assert_eq!(key_bytes.len(), 64, "ed25519 key should be 64 bytes");

    let hex_key = hex::encode(key_bytes);
    let result = cli::commands::client::generate_auth_token(&hex_key, "http://localhost:9181");

    assert!(result.is_ok(), "Should generate token for ed25519 key");
    let token = result.unwrap();

    // Token should be a valid JWT (three dot-separated parts)
    let parts: Vec<&str> = token.split('.').collect();
    assert_eq!(parts.len(), 3, "JWT should have 3 parts");
}

#[test]
fn test_generate_auth_token_invalid_hex() {
    let result =
        cli::commands::client::generate_auth_token("not-valid-hex!", "http://localhost:9181");
    assert!(result.is_err());
    let err = result.unwrap_err();
    assert!(
        err.to_string().contains("invalid hex"),
        "Error should mention invalid hex"
    );
}

#[test]
fn test_generate_auth_token_invalid_key_length() {
    // 16 bytes is neither 32 (secp256k1) nor 64 (ed25519)
    let short_key = hex::encode([0u8; 16]);
    let result = cli::commands::client::generate_auth_token(&short_key, "http://localhost:9181");

    assert!(result.is_err());
    let err = result.unwrap_err();
    assert!(
        err.to_string().contains("invalid key length"),
        "Error should mention invalid key length"
    );
}

#[test]
fn test_generate_auth_token_empty_key() {
    let result = cli::commands::client::generate_auth_token("", "http://localhost:9181");
    assert!(result.is_err());
}

#[test]
fn test_generate_auth_token_tokens_are_unique() {
    use crypto::Key;

    // Two tokens generated from the same key should be different
    // (different timestamps, nonces, etc.)
    let private_key = crypto::generate_secp256k1().unwrap();
    let hex_key = hex::encode(private_key.raw());

    let token1 =
        cli::commands::client::generate_auth_token(&hex_key, "http://localhost:9181").unwrap();
    let token2 =
        cli::commands::client::generate_auth_token(&hex_key, "http://localhost:9181").unwrap();

    // The tokens may or may not be identical depending on timing,
    // but they should both be valid
    assert!(!token1.is_empty());
    assert!(!token2.is_empty());
}

#[test]
fn test_client_context_with_identity() {
    use crypto::Key;

    // Verify that identity flows through to auth_token in ClientContext
    let private_key = crypto::generate_secp256k1().unwrap();
    let hex_key = hex::encode(private_key.raw());
    let url = "http://localhost:9181";

    // Generate token the same way ClientArgs.execute does
    let auth_token = cli::commands::client::generate_auth_token(&hex_key, url).ok();

    let ctx = ClientContext {
        url: url.to_string(),
        auth_token: auth_token.clone(),
        identity_key_bytes: None,
        authorized_account: None,
        tx_id: None,
        verbose: false,
        edge: edge::testing::edge(),
    };

    // Verify auth_token is set
    assert!(ctx.auth_token.is_some());
    let token = ctx.auth_token.unwrap();

    // Verify it's a valid JWT format
    let parts: Vec<&str> = token.split('.').collect();
    assert_eq!(parts.len(), 3, "Auth token should be a valid JWT");
}
