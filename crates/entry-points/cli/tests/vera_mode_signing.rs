//! `defradb start` refuses block signing turned off on a node whose document
//! ACP is Vera, from the flags, the config file and the environment, before
//! it opens or writes anything.

use clap::Parser;
use cli::cli::{Cli, Command};
use cli::config::Config;
#[cfg(feature = "vera")]
use cli::error::Error;

#[cfg(feature = "vera")]
const REFUSAL: &str = "block signing is turned off by datastore.no_signing (--no-signing) while \
    acp.document_type (--document-acp-type, DEFRA_ACP_DOCUMENT_TYPE) puts the node in Vera mode: \
    a node in Vera mode signs every block it writes; remove one of the two settings";

/// The merged configuration `defradb <global> start <start>` runs with, or
/// its refusal.
fn start_config(
    root: &std::path::Path,
    global: &[&str],
    start: &[&str],
) -> cli::error::Result<Config> {
    let mut args = vec!["defradb", "--rootdir", root.to_str().unwrap()];
    args.extend_from_slice(global);
    args.push("start");
    args.extend_from_slice(start);
    let cli = Cli::try_parse_from(args).unwrap();
    let mut config = Config::load(&cli)?;
    let Command::Start(start) = &cli.command else {
        panic!("expected the start command")
    };
    start.apply_to_config(&mut config)?;
    Ok(config)
}

#[cfg(feature = "vera")]
fn assert_refused(result: cli::error::Result<Config>) {
    let error = result.expect_err("signing off contradicts Vera mode");
    assert!(matches!(error, Error::SigningOffInVeraMode(_)), "{error:?}");
    assert_eq!(error.to_string(), REFUSAL);
}

#[cfg(feature = "vera")]
#[test]
#[mantra_macros::req_test("defra.acp.vera_mode.signing")]
fn no_signing_and_vera_from_flags_are_refused() {
    let root = tempfile::tempdir().unwrap();
    assert_refused(start_config(
        root.path(),
        &["--document-acp-type", "vera"],
        &["--no-signing"],
    ));
}

#[cfg(feature = "vera")]
#[test]
#[mantra_macros::req_test("defra.acp.vera_mode.signing")]
fn no_signing_and_vera_from_the_config_file_are_refused() {
    let root = tempfile::tempdir().unwrap();
    std::fs::write(
        root.path().join("config.yaml"),
        "datastore:\n  no_signing: true\nacp:\n  document_type: vera\n",
    )
    .unwrap();
    assert_refused(start_config(root.path(), &[], &[]));
}

#[cfg(feature = "vera")]
#[test]
fn no_signing_in_the_config_file_and_vera_from_a_flag_are_refused() {
    let root = tempfile::tempdir().unwrap();
    std::fs::write(
        root.path().join("config.yaml"),
        "datastore:\n  no_signing: true\n",
    )
    .unwrap();
    assert_refused(start_config(
        root.path(),
        &["--document-acp-type", "vera"],
        &[],
    ));
}

/// The binary reads the type from `DEFRA_ACP_DOCUMENT_TYPE` and refuses
/// before it writes its config file or opens a store.
#[cfg(feature = "vera")]
#[test]
#[mantra_macros::req_test("defra.acp.vera_mode.signing")]
fn no_signing_and_vera_from_the_environment_are_refused_before_anything_opens() {
    let root = tempfile::tempdir().unwrap();
    let output = std::process::Command::new(env!("CARGO_BIN_EXE_defradb"))
        .arg("--rootdir")
        .arg(root.path())
        .args(["start", "--no-signing"])
        .env("DEFRA_ACP_DOCUMENT_TYPE", "vera")
        .output()
        .expect("run defradb");
    assert!(!output.status.success(), "{output:?}");
    let printed = String::from_utf8_lossy(&output.stderr);
    assert!(printed.contains(REFUSAL), "{printed}");
    assert_eq!(
        std::fs::read_dir(root.path()).unwrap().count(),
        0,
        "the refused start leaves its root directory empty"
    );
}

#[cfg(feature = "vera")]
#[test]
fn vera_without_no_signing_signs() {
    let root = tempfile::tempdir().unwrap();
    let config = start_config(root.path(), &["--document-acp-type", "vera"], &[]).unwrap();
    assert!(config.signs_blocks().unwrap());
}

#[test]
fn no_signing_without_vera_writes_unsigned_blocks() {
    let root = tempfile::tempdir().unwrap();
    let config = start_config(
        root.path(),
        &["--document-acp-type", "local"],
        &["--no-signing"],
    )
    .unwrap();
    assert!(!config.signs_blocks().unwrap());
}
