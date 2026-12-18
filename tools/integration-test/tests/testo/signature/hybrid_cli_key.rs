use std::process::Command;
use std::sync::Arc;

use clap::Parser;
use cli::cli::{Cli, Command as CliCommand};
use identity::Identity;
use keyring::{FileKeyring, KeyHandle, KeyType, Keyring, ED25519_ML_DSA_65_SEED_PREFIX};
use serde_json::Value;

fn cli(root: &tempfile::TempDir, key_dir: &std::path::Path) -> Command {
    let mut command = Command::new(integration_test::rust_binary());
    command
        .arg("--rootdir")
        .arg(root.path())
        .arg("--keyring-path")
        .arg(key_dir)
        .args(["--keyring-backend", "file"]);
    command
}

#[test]
#[mantra_macros::req_test("defra.signature.hybrid_cli_key_roundtrip")]
fn printed_hybrid_keys_keep_their_did() {
    let root = tempfile::tempdir().unwrap();
    for format in ["json", "text"] {
        let output = Command::new(integration_test::rust_binary())
            .arg("--rootdir")
            .arg(root.path())
            .args([
                "identity",
                "new",
                "--type",
                "ed25519-mldsa65",
                "--output",
                format,
            ])
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        let stdout = String::from_utf8(output.stdout).unwrap();
        let json: Value;
        let (key, did) = if format == "json" {
            json = serde_json::from_str(&stdout).unwrap();
            (
                json["PrivateKey"].as_str().unwrap(),
                json["DID"].as_str().unwrap(),
            )
        } else {
            let mut lines = stdout.lines();
            (
                lines.next().unwrap().strip_prefix("Private key: ").unwrap(),
                lines.next().unwrap().strip_prefix("DID: ").unwrap(),
            )
        };
        let seed_hex = key.strip_prefix(ED25519_ML_DSA_65_SEED_PREFIX).unwrap();
        assert_eq!(hex::decode(seed_hex).unwrap().len(), 64);
        let bearer = cli::commands::client::generate_auth_token(key, "defradb").unwrap();
        let token_identity = identity::from_token(bearer.as_bytes()).unwrap();
        assert_eq!(token_identity.did().unwrap().to_string(), did);

        let parsed = Cli::try_parse_from(["defradb", "start", "--identity", key]).unwrap();
        let CliCommand::Start(start) = parsed.command else {
            panic!("expected a start command");
        };
        let started_as = start.parse_user_identity().unwrap().unwrap();
        assert_eq!(started_as.did().unwrap().to_string(), did);
    }
}

#[test]
#[mantra_macros::req_test("defra.signature.hybrid_cli_key_roundtrip")]
fn named_hybrid_keys_return_both_seeds() {
    let root = tempfile::tempdir().unwrap();
    let key_dir = root.path().join("keys");
    let output = cli(&root, &key_dir)
        .args([
            "identity",
            "new",
            "--type",
            "ed25519-mldsa65",
            "--name",
            "signer",
        ])
        .env("DEFRA_KEYRING_SECRET", "test password")
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let json: Value = serde_json::from_slice(&output.stdout).unwrap();

    let keyring: Arc<dyn Keyring> =
        Arc::new(FileKeyring::open(&key_dir, &b"test password"[..]).unwrap());
    let named =
        KeyHandle::new_verified(Arc::clone(&keyring), "signer", KeyType::Ed25519MlDsa65).unwrap();
    let seeds = named.get_key_bytes().unwrap();
    assert_eq!(seeds.len(), 64);
    let identity =
        identity::RawIdentity::from_bytes(crypto::KeyType::Ed25519MlDsa65, &seeds).unwrap();
    assert_eq!(
        identity.did().unwrap().to_string(),
        json["did"].as_str().unwrap()
    );

    let mut raw_seeds = [0x5a; 64];
    raw_seeds[..ED25519_ML_DSA_65_SEED_PREFIX.len()]
        .copy_from_slice(ED25519_ML_DSA_65_SEED_PREFIX.as_bytes());
    keyring.set("raw", &raw_seeds).unwrap();
    let raw =
        KeyHandle::new_verified(Arc::clone(&keyring), "raw", KeyType::Ed25519MlDsa65).unwrap();
    assert_eq!(raw.get_key_bytes().unwrap().as_slice(), raw_seeds);

    keyring.set("short", b"ed25519-mldsa65:short").unwrap();
    let Err(keyring::Error::Decryption(message)) =
        KeyHandle::new_verified(keyring, "short", KeyType::Ed25519MlDsa65)
    else {
        panic!("expected a decryption error for an invalid seed length");
    };
    assert_eq!(
        message,
        "invalid key length for Ed25519MlDsa65: expected 64 bytes, got 5"
    );
}

#[test]
#[mantra_macros::req_test("defra.signature.hybrid_cli_key_roundtrip")]
fn hybrid_jwk_exports_and_imports() {
    let root = tempfile::tempdir().unwrap();
    let key_dir = root.path().join("keys");
    let new = cli(&root, &key_dir)
        .args([
            "identity",
            "new",
            "--type",
            "ed25519-mldsa65",
            "--name",
            "source",
            "--output-key",
            "--output",
            "json",
        ])
        .env("DEFRA_KEYRING_SECRET", "test password")
        .output()
        .unwrap();
    assert!(
        new.status.success(),
        "{}",
        String::from_utf8_lossy(&new.stderr)
    );
    let jwk: Value = serde_json::from_slice(&new.stdout).unwrap();
    assert_eq!(jwk["kty"], "AKP");
    assert_eq!(jwk["alg"], "EdDSA-MLDSA65");
    let source_did = jwk["did"].as_str().unwrap().to_owned();

    let jwk_path = root.path().join("hybrid.jwk");
    std::fs::write(&jwk_path, new.stdout).unwrap();
    let imported = cli(&root, &key_dir)
        .args([
            "identity",
            "import",
            "--name",
            "imported",
            "--file",
            jwk_path.to_str().unwrap(),
            "--output",
            "json",
        ])
        .env("DEFRA_KEYRING_SECRET", "test password")
        .output()
        .unwrap();
    assert!(
        imported.status.success(),
        "{}",
        String::from_utf8_lossy(&imported.stderr)
    );
    let imported_json: Value = serde_json::from_slice(&imported.stdout).unwrap();
    assert_eq!(imported_json["did"], source_did);

    let exported = cli(&root, &key_dir)
        .args([
            "identity", "export", "--name", "imported", "--output", "json",
        ])
        .env("DEFRA_KEYRING_SECRET", "test password")
        .output()
        .unwrap();
    assert!(
        exported.status.success(),
        "{}",
        String::from_utf8_lossy(&exported.stderr)
    );
    let exported_json: Value = serde_json::from_slice(&exported.stdout).unwrap();
    assert_eq!(exported_json["did"], source_did);
    assert_eq!(exported_json["alg"], "EdDSA-MLDSA65");
}
