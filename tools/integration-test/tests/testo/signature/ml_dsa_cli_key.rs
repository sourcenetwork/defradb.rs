use std::process::Command;
use std::sync::Arc;

use clap::Parser;
use cli::cli::{Cli, Command as CliCommand};
use identity::Identity;
use keyring::{FileKeyring, KeyHandle, KeyType, Keyring};
use serde_json::Value;

#[test]
#[mantra_macros::req_test("defra.signature.ml_dsa_cli_key_roundtrip")]
fn printed_ml_dsa_keys_keep_their_did() {
    let root = tempfile::tempdir().unwrap();
    for format in ["json", "text"] {
        let output = Command::new(integration_test::rust_binary())
            .arg("--rootdir")
            .arg(root.path())
            .args(["identity", "new", "--type", "mldsa65", "--output", format])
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
        let seed_hex = key.strip_prefix("mldsa65:").unwrap();
        assert_eq!(hex::decode(seed_hex).unwrap().len(), 32);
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
#[mantra_macros::req_test("defra.signature.ml_dsa_cli_key_roundtrip")]
fn named_ml_dsa_keys_return_the_raw_seed() {
    let root = tempfile::tempdir().unwrap();
    let key_dir = root.path().join("keys");
    let output = Command::new(integration_test::rust_binary())
        .arg("--rootdir")
        .arg(root.path())
        .arg("--keyring-path")
        .arg(&key_dir)
        .args([
            "--keyring-backend",
            "file",
            "identity",
            "new",
            "--type",
            "mldsa65",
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
    let named = KeyHandle::new_verified(Arc::clone(&keyring), "signer", KeyType::MlDsa65).unwrap();
    let seed = named.get_key_bytes().unwrap();
    assert_eq!(seed.len(), 32);
    let identity = identity::RawIdentity::from_bytes(crypto::KeyType::MlDsa65, &seed).unwrap();
    assert_eq!(
        identity.did().unwrap().to_string(),
        json["did"].as_str().unwrap()
    );

    let raw_seed = *b"mldsa65:abcdefghijklmnopqrstuvwx";
    keyring.set("raw", &raw_seed).unwrap();
    let raw = KeyHandle::new_verified(Arc::clone(&keyring), "raw", KeyType::MlDsa65).unwrap();
    assert_eq!(raw.get_key_bytes().unwrap().as_slice(), raw_seed);

    keyring.set("short", b"mldsa65:short").unwrap();
    let Err(keyring::Error::Decryption(message)) =
        KeyHandle::new_verified(keyring, "short", KeyType::MlDsa65)
    else {
        panic!("expected a decryption error for an invalid seed length");
    };
    assert_eq!(
        message,
        "invalid key length for MlDsa65: expected 32 bytes, got 5"
    );
}
