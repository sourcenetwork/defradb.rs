//! Shared scaffolding for binary-axis conformance: locate the release artifact
//! under test, launch it, and drive it through the CLI.

use std::path::{Path, PathBuf};
use std::process::Command;

use serde_json::Value;

#[path = "support/client.rs"]
mod client;
#[path = "support/cluster.rs"]
mod cluster;
#[path = "support/fixtures.rs"]
mod fixtures;

pub use client::DefraClient;
pub use cluster::TestCluster;
pub use fixtures::{users_schema_with_policy, PRODUCT_SCHEMA, USER_ACP_POLICY};

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("create a temporary directory: {source}")]
    TempDir {
        #[source]
        source: std::io::Error,
    },
    #[error("run {command}: {source}")]
    Command {
        command: String,
        #[source]
        source: std::io::Error,
    },
    #[error("command failed (exit {status}): stderr={stderr}, stdout={stdout}")]
    CommandFailed {
        status: std::process::ExitStatus,
        stderr: String,
        stdout: String,
    },
    #[error("parse {context}: {source}")]
    Json {
        context: String,
        #[source]
        source: serde_json::Error,
    },
    #[error("identity output has no {0}")]
    MissingIdentity(&'static str),
    #[error("transaction output has no id")]
    MissingTransactionId,
    #[error("the node launcher failed: {0}")]
    Launch(#[from] integration_test::Error),
}

pub type Result<T> = std::result::Result<T, Error>;

/// The artifact under test.
///
/// Defaults to `target/debug/defradb` - the binary that `cargo test --workspace`
/// rebuilds fresh for the exact revision under test. We deliberately do NOT
/// prefer `target/release/defradb`: a self-hosted CI runner caches `target/`, so a
/// release binary left over from an earlier run can be stale and silently
/// validate old behavior.
///
/// Override with `DEFRA_CONFORMANCE_BINARY` to validate a specific shipped
/// artifact.
pub fn release_binary() -> PathBuf {
    let root = workspace_root();

    std::env::var_os("DEFRA_CONFORMANCE_BINARY")
        .map(PathBuf::from)
        .unwrap_or_else(|| root.join("target/debug/defradb"))
}

pub fn workspace_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .expect("proofs/ has a parent (the workspace root)")
        .to_path_buf()
}

#[derive(Clone, Debug)]
pub struct TestIdentity {
    pub private_key_hex: String,
    pub did: String,
}

pub fn generate_identity(binary_path: &Path) -> Result<TestIdentity> {
    let root = tempfile::tempdir().map_err(|source| Error::TempDir { source })?;
    let command = format!(
        "{} --rootdir {} identity new",
        binary_path.display(),
        root.path().display()
    );
    let output = Command::new(binary_path)
        .arg("--rootdir")
        .arg(root.path())
        .args(["identity", "new"])
        .output()
        .map_err(|source| Error::Command { command, source })?;
    if !output.status.success() {
        return Err(Error::CommandFailed {
            status: output.status,
            stderr: String::from_utf8_lossy(&output.stderr).trim().to_owned(),
            stdout: String::from_utf8_lossy(&output.stdout).trim().to_owned(),
        });
    }
    parse_identity_output(&String::from_utf8_lossy(&output.stdout))
}

fn parse_identity_output(output: &str) -> Result<TestIdentity> {
    let trimmed = output.trim();
    if trimmed.starts_with('{') {
        let value: Value = serde_json::from_str(trimmed).map_err(|source| Error::Json {
            context: "identity output".to_owned(),
            source,
        })?;
        let private_key_hex = value
            .get("private_key")
            .or_else(|| value.get("PrivateKey"))
            .and_then(Value::as_str)
            .ok_or(Error::MissingIdentity("private key"))?;
        let did = value
            .get("did")
            .or_else(|| value.get("DID"))
            .and_then(Value::as_str)
            .ok_or(Error::MissingIdentity("DID"))?;
        return Ok(TestIdentity {
            private_key_hex: private_key_hex.to_owned(),
            did: did.to_owned(),
        });
    }

    let mut private_key_hex = None;
    let mut did = None;
    for line in trimmed.lines() {
        if let Some(key) = line.strip_prefix("Private key: ") {
            private_key_hex = Some(key.trim().to_owned());
        } else if let Some(value) = line.strip_prefix("DID: ") {
            did = Some(value.trim().to_owned());
        }
    }
    Ok(TestIdentity {
        private_key_hex: private_key_hex.ok_or(Error::MissingIdentity("private key"))?,
        did: did.ok_or(Error::MissingIdentity("DID"))?,
    })
}
