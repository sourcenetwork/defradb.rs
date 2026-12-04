//! `defradb identity token` prints a bearer token for a client that sends
//! one itself, valid for 15 minutes unless a lifetime is asked for, and
//! warns when the lifetime asked for is longer than a day.

use std::process::Command;
use std::time::{SystemTime, UNIX_EPOCH};

use crypto::Key;
use identity::Identity;

const AUDIENCE: &str = "127.0.0.1:5432";

struct Minted {
    token: String,
    warning: String,
}

fn mint(key_hex: &str, lifetime: Option<&str>) -> Minted {
    let root = tempfile::tempdir().unwrap();
    let mut command = Command::new(env!("CARGO_BIN_EXE_defradb"));
    command
        .arg("--rootdir")
        .arg(root.path())
        .args(["identity", "token", "--identity", key_hex])
        .args(["--audience", AUDIENCE]);
    if let Some(lifetime) = lifetime {
        command.args(["--token-lifetime", lifetime]);
    }
    let output = command.output().expect("run defradb identity token");
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    Minted {
        token: String::from_utf8(output.stdout).unwrap().trim().to_owned(),
        warning: String::from_utf8(output.stderr).unwrap(),
    }
}

fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_secs()
}

#[test]
#[mantra_macros::req_test("defra.auth.token_command")]
fn a_printed_token_proves_its_identity_for_the_lifetime_asked_for() {
    let key = crypto::generate_ed25519().unwrap();
    let key_hex = hex::encode(key.raw());
    let did = identity::RawIdentity::from_private_key(key)
        .unwrap()
        .did()
        .unwrap();

    for (lifetime, seconds, warned) in [
        (None, 15 * 60, false),
        (Some("24h"), 24 * 60 * 60, false),
        (Some("30d"), 30 * 24 * 60 * 60, true),
    ] {
        let before = now();
        let minted = mint(&key_hex, lifetime);
        let after = now();
        let caller = identity::auth::verify_bearer(&minted.token, &[AUDIENCE])
            .unwrap_or_else(|rejection| panic!("{lifetime:?}: {rejection}"));
        assert_eq!(caller.did, did, "{lifetime:?}");
        assert!(
            (before + seconds..=after + seconds).contains(&caller.expires_at),
            "{lifetime:?}: expires at {}, minted between {before} and {after}",
            caller.expires_at
        );
        assert_eq!(
            minted.warning.contains("warning: this token is valid for"),
            warned,
            "{lifetime:?}: {}",
            minted.warning
        );
    }
}

#[test]
#[mantra_macros::req_test("defra.auth.token_command")]
fn a_lifetime_that_is_zero_or_not_a_duration_is_refused() {
    let key_hex = hex::encode(crypto::generate_ed25519().unwrap().raw());
    for lifetime in ["0", "0m", "15x", "m", "-5m"] {
        let root = tempfile::tempdir().unwrap();
        let output = Command::new(env!("CARGO_BIN_EXE_defradb"))
            .arg("--rootdir")
            .arg(root.path())
            .args(["identity", "token", "--identity", &key_hex])
            .args(["--audience", AUDIENCE, "--token-lifetime", lifetime])
            .output()
            .unwrap();
        assert!(!output.status.success(), "{lifetime} was accepted");
        assert!(output.stdout.is_empty(), "{lifetime} printed a token");
    }
}

/// Runs `defradb` under `root` with a file keyring: its stdout, after
/// asserting it succeeded.
fn defradb(root: &std::path::Path, args: &[&str]) -> String {
    let output = Command::new(env!("CARGO_BIN_EXE_defradb"))
        .arg("--rootdir")
        .arg(root)
        .args(["--keyring-backend", "file"])
        .args(args)
        .env("DEFRA_KEYRING_SECRET", "identity-token-test-secret")
        .output()
        .expect("run defradb");
    assert!(
        output.status.success(),
        "{args:?}: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8(output.stdout).unwrap()
}

/// A token printed for a named identity is signed by that identity's own
/// key, whatever its type: a P-256 key is 32 bytes like a secp256k1 one,
/// and is not taken for one. An audience given as a URL names the node's
/// host and port, as the node checks it.
#[test]
#[mantra_macros::req_test("defra.auth.token_command")]
fn a_token_for_a_named_identity_proves_that_identity_for_the_url_given() {
    let root = tempfile::tempdir().unwrap();
    for key_type in ["secp256r1", "secp256k1", "ed25519"] {
        let created = defradb(
            root.path(),
            &[
                "identity", "new", "--type", key_type, "--name", key_type, "--output", "json",
            ],
        );
        let did = serde_json::from_str::<serde_json::Value>(&created).unwrap()["did"]
            .as_str()
            .unwrap()
            .to_owned();
        let token = defradb(
            root.path(),
            &[
                "identity",
                "token",
                "--name",
                key_type,
                "--audience",
                &format!("http://{AUDIENCE}/"),
            ],
        );
        let caller = identity::auth::verify_bearer(token.trim(), &[AUDIENCE])
            .unwrap_or_else(|rejection| panic!("{key_type}: {rejection}"));
        assert_eq!(caller.did.to_string(), did, "{key_type}");
    }
}

/// A token printed for an inline identity is signed by that identity, a
/// P-256 one included: given as `<type>:<hex>` from the key `identity new`
/// prints, or as the hex `keyring get` prints for a named identity.
#[test]
#[mantra_macros::req_test("defra.auth.token_command")]
fn a_token_for_an_inline_identity_proves_that_identity_whatever_its_type() {
    let root = tempfile::tempdir().unwrap();
    for key_type in ["secp256r1", "secp256k1", "ed25519"] {
        let created = defradb(
            root.path(),
            &["identity", "new", "--type", key_type, "--output", "json"],
        );
        let created = serde_json::from_str::<serde_json::Value>(&created).unwrap();
        let typed = format!("{key_type}:{}", created["PrivateKey"].as_str().unwrap());

        let named = defradb(
            root.path(),
            &[
                "identity", "new", "--type", key_type, "--name", key_type, "--output", "json",
            ],
        );
        let named_did = serde_json::from_str::<serde_json::Value>(&named).unwrap()["did"]
            .as_str()
            .unwrap()
            .to_owned();
        let kept = defradb(root.path(), &["--development", "keyring", "get", key_type]);

        for (flag, did) in [
            (typed.as_str(), created["DID"].as_str().unwrap()),
            (kept.trim(), named_did.as_str()),
        ] {
            let token = defradb(
                root.path(),
                &[
                    "identity",
                    "token",
                    "--identity",
                    flag,
                    "--audience",
                    AUDIENCE,
                ],
            );
            let caller = identity::auth::verify_bearer(token.trim(), &[AUDIENCE])
                .unwrap_or_else(|rejection| panic!("{key_type}: {rejection}"));
            assert_eq!(caller.did.to_string(), did, "{key_type}");
        }
    }
}
