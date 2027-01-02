use clap::Parser;
use cli::cli::Cli;

fn parse(args: &[&str]) -> Result<Cli, clap::Error> {
    let mut argv = vec!["defra"];
    argv.extend_from_slice(args);
    Cli::try_parse_from(argv)
}

#[test]
#[mantra_macros::req_test("defra.cli.config.global_options")]
fn the_last_global_value_wins_across_command_levels() {
    for args in [
        ["--log-level", "info", "--log-level", "debug", "version"],
        ["--log-level", "info", "version", "--log-level", "debug"],
        ["version", "--log-level", "info", "--log-level", "debug"],
    ] {
        assert_eq!(
            parse(&args).unwrap().log_level.as_deref(),
            Some("debug"),
            "{args:?}"
        );
    }
    let cli = parse(&[
        "--log-source",
        "client",
        "--log-source",
        "action",
        "list",
        "--log-source=false",
    ])
    .unwrap();
    assert_eq!(cli.log_source, Some(false));

    // A bad environment default would fail config loading if it beat the flag.
    let root = tempfile::tempdir().unwrap();
    let output = std::process::Command::new(env!("CARGO_BIN_EXE_defradb"))
        .env_clear()
        .env("DEFRA_ROOTDIR", root.path())
        .env("DEFRA_LOG_LEVEL", "invalid")
        .args([
            "--log-level=info",
            "version",
            "--log-level=debug",
            "--format=json",
        ])
        .output()
        .unwrap();
    assert!(output.status.success(), "{output:?}");
    assert!(serde_json::from_slice::<serde_json::Value>(&output.stdout)
        .unwrap()
        .is_object());
}

#[test]
#[mantra_macros::req_test("defra.cli.config.global_options")]
fn global_precedence_preserves_lists_and_local_conflicts() {
    let cli = parse(&["hub", "--member", "alice", "--member", "bob"]).unwrap();
    let cli::cli::Command::Hub(hub) = cli.command else {
        panic!("expected the hub command")
    };
    assert_eq!(hub.members, ["alice", "bob"]);
    let error = parse(&["version", "--format=text", "--format=json"]).unwrap_err();
    assert_eq!(error.kind(), clap::error::ErrorKind::ArgumentConflict);
}
#[test]
fn new_cli_rename_surface_parses() {
    assert!(parse(&["client", "action", "list"]).is_ok());
    assert!(parse(&["client", "collection", "add", "type User { name: String }"]).is_ok());
    assert!(parse(&[
        "client",
        "document",
        "add",
        "--collection-name",
        "User",
        r#"{"name":"Alice"}"#,
    ])
    .is_ok());
    assert!(parse(&["client", "index", "new", "-c", "User", "-f", "name"]).is_ok());
    assert!(parse(&[
        "client",
        "encrypted-index",
        "new",
        "-c",
        "User",
        "--field",
        "name",
    ])
    .is_ok());
    assert!(parse(&["client", "tx", "new"]).is_ok());
    assert!(parse(&["keyring", "new"]).is_ok());
    assert!(parse(&["--development", "keyring", "add", "test-key", "deadbeef"]).is_ok());
    assert!(parse(&["--development", "keyring", "get", "test-key"]).is_ok());
    assert!(parse(&[
        "client",
        "acp",
        "collection",
        "relationship",
        "add",
        "--collection",
        "Users",
        "--relation",
        "reader",
        "--actor",
        "did:key:z6MkhaXgBZDvotDkL5257faiztiGiC2QtKLGpbnnEGta2doK",
    ])
    .is_ok());
    assert!(parse(&[
        "client",
        "acp",
        "collection",
        "relationship",
        "delete",
        "-c",
        "Users",
        "-r",
        "reader",
        "-a",
        "did:key:z6MkhaXgBZDvotDkL5257faiztiGiC2QtKLGpbnnEGta2doK",
    ])
    .is_ok());
    assert!(parse(&[
        "client",
        "acp",
        "node",
        "relationship",
        "add",
        "-r",
        "admin",
        "-a",
        "did:key:z6MkhaXgBZDvotDkL5257faiztiGiC2QtKLGpbnnEGta2doK",
    ])
    .is_ok());
}

#[test]
fn old_cli_rename_aliases_are_rejected() {
    assert!(parse(&["client", "schema", "add", "type User { name: String }"]).is_err());
    assert!(parse(&["client", "collection", "schema"]).is_err());
    assert!(parse(&["client", "collection", "docIDs"]).is_err());
    assert!(parse(&["client", "index", "create", "-c", "User", "-f", "name"]).is_err());
    assert!(parse(&[
        "client",
        "encrypted-index",
        "add",
        "-c",
        "User",
        "--field",
        "name"
    ])
    .is_err());
    assert!(parse(&["client", "tx", "create"]).is_err());
    assert!(parse(&["keyring", "generate"]).is_err());
    assert!(parse(&["keyring", "import", "test-key", "deadbeef"]).is_err());
    assert!(parse(&["keyring", "export", "test-key"]).is_err());
    assert!(parse(&[
        "client",
        "document",
        "add",
        "--name",
        "User",
        r#"{"name":"Alice"}"#,
    ])
    .is_err());
}
