use keyring::{FileKeyring, Keyring, ENCRYPTION_KEY, PEER_KEY, PREVIOUS_ENCRYPTION_KEYS};

use super::{ensure_replaceable, saved_keyring_path, stored_in};
use crate::commands::wizard::flow::Answers;
use crate::commands::wizard::step::{KeyKind, StoredKeys};
use crate::config::{Config, KeyringConfig};

fn keyring(dir: &std::path::Path, secret: &str) -> FileKeyring {
    FileKeyring::open(dir, secret.as_bytes().to_vec()).expect("file keyring")
}

#[test]
fn an_empty_keyring_holds_none_of_the_keys() {
    let dir = tempfile::tempdir().expect("temp dir");
    let stored = stored_in(&keyring(dir.path(), "secret")).expect("inspect");

    assert!(stored.present.is_empty());
    assert!(stored.readable);
}

#[test]
fn stored_keys_are_found_by_name() {
    let dir = tempfile::tempdir().expect("temp dir");
    let keys = keyring(dir.path(), "secret");
    keys.set(PEER_KEY, &[1u8; 64]).unwrap();
    keys.set(ENCRYPTION_KEY, &[2u8; 32]).unwrap();
    let stored = stored_in(&keys).expect("inspect");

    assert_eq!(stored.present, vec![KeyKind::Peer, KeyKind::Encryption]);
    assert!(stored.readable);
}

#[test]
fn keys_written_with_another_secret_are_present_but_unreadable() {
    let dir = tempfile::tempdir().expect("temp dir");
    keyring(dir.path(), "first")
        .set(PEER_KEY, &[1u8; 64])
        .unwrap();
    let stored = stored_in(&keyring(dir.path(), "second")).expect("inspect");

    assert_eq!(stored.present, vec![KeyKind::Peer]);
    assert!(!stored.readable);
}

fn answers(keep_existing: bool, present: &[KeyKind]) -> Answers {
    Answers {
        keep_existing,
        stored: StoredKeys {
            present: present.to_vec(),
            readable: true,
            malformed: Vec::new(),
        },
        ..Answers::default()
    }
}

#[test]
fn a_key_not_listed_when_the_wizard_looked_is_not_overwritten() {
    let dir = tempfile::tempdir().expect("temp dir");
    let keys = keyring(dir.path(), "secret");
    keys.set(ENCRYPTION_KEY, &[2u8; 32]).unwrap();
    let error =
        ensure_replaceable(&keys, &[KeyKind::Encryption], &answers(false, &[])).unwrap_err();

    assert_eq!(
        error.to_string(),
        "the keyring already holds the encryption key, and it was not chosen to be replaced; nothing was overwritten"
    );
}

#[test]
fn a_kept_key_is_not_overwritten() {
    let dir = tempfile::tempdir().expect("temp dir");
    let keys = keyring(dir.path(), "secret");
    keys.set(PEER_KEY, &[1u8; 64]).unwrap();

    assert!(ensure_replaceable(&keys, &[KeyKind::Peer], &answers(true, &[KeyKind::Peer])).is_err());
}

#[test]
fn a_key_the_user_chose_to_replace_may_be_written() {
    let dir = tempfile::tempdir().expect("temp dir");
    let keys = keyring(dir.path(), "secret");
    keys.set(PEER_KEY, &[1u8; 64]).unwrap();

    ensure_replaceable(&keys, &[KeyKind::Peer], &answers(false, &[KeyKind::Peer]))
        .expect("replace was chosen");
}

#[test]
fn an_unreadable_key_is_not_overwritten_unless_replace_was_chosen() {
    let dir = tempfile::tempdir().expect("temp dir");
    keyring(dir.path(), "first")
        .set(PEER_KEY, &[1u8; 64])
        .unwrap();
    let keys = keyring(dir.path(), "second");

    assert!(ensure_replaceable(&keys, &[KeyKind::Peer], &answers(false, &[])).is_err());
    ensure_replaceable(&keys, &[KeyKind::Peer], &answers(false, &[KeyKind::Peer]))
        .expect("replace was chosen");
}

#[test]
fn missing_keys_may_be_written() {
    let dir = tempfile::tempdir().expect("temp dir");
    let keys = keyring(dir.path(), "secret");
    keys.set(PEER_KEY, &[1u8; 64]).unwrap();

    ensure_replaceable(
        &keys,
        &[
            KeyKind::Identity,
            KeyKind::Encryption,
            KeyKind::SearchableEncryption,
        ],
        &answers(true, &[KeyKind::Peer]),
    )
    .expect("none of them is stored");
}

#[test]
fn one_protected_key_refuses_the_whole_batch() {
    let dir = tempfile::tempdir().expect("temp dir");
    let keys = keyring(dir.path(), "secret");
    keys.set(ENCRYPTION_KEY, &[2u8; 32]).unwrap();

    assert!(ensure_replaceable(
        &keys,
        &[KeyKind::Identity, KeyKind::Peer, KeyKind::Encryption],
        &answers(false, &[]),
    )
    .is_err());
}

#[test]
fn an_unreadable_retired_encryption_key_makes_the_keyring_unreadable() {
    let dir = tempfile::tempdir().expect("temp dir");
    keyring(dir.path(), "first")
        .set(PREVIOUS_ENCRYPTION_KEYS, &[1u8; 32])
        .unwrap();
    let keys = keyring(dir.path(), "second");
    keys.set(ENCRYPTION_KEY, &[2u8; 32]).unwrap();
    let stored = stored_in(&keys).expect("inspect");

    assert_eq!(stored.present, vec![KeyKind::Encryption]);
    assert!(!stored.readable);
}

#[test]
fn a_retired_encryption_key_alone_counts_as_the_encryption_key() {
    let dir = tempfile::tempdir().expect("temp dir");
    let keys = keyring(dir.path(), "secret");
    keys.set(PREVIOUS_ENCRYPTION_KEYS, &[1u8; 32]).unwrap();
    let stored = stored_in(&keys).expect("inspect");

    assert_eq!(stored.present, vec![KeyKind::Encryption]);
    assert!(stored.readable);
}

fn config(rootdir: &str, keyring_path: &str) -> Config {
    Config {
        rootdir: rootdir.into(),
        keyring: KeyringConfig {
            path: keyring_path.into(),
            ..KeyringConfig::default()
        },
        ..Config::default()
    }
}

#[test]
fn a_keyring_path_under_the_rootdir_is_saved_relative_to_it() {
    // As `Config::load` leaves it: a relative path joined onto the rootdir.
    let relative_root = config(
        "node",
        &std::path::Path::new("node")
            .join("keys")
            .display()
            .to_string(),
    );
    assert_eq!(saved_keyring_path(&relative_root), "keys");

    let root = std::env::temp_dir().join("root");
    let absolute_root = config(
        &root.display().to_string(),
        &root.join("keys").display().to_string(),
    );
    assert_eq!(saved_keyring_path(&absolute_root), "keys");
}

#[test]
fn a_keyring_path_outside_the_rootdir_is_saved_as_it_is() {
    let elsewhere = std::env::temp_dir().join("elsewhere").display().to_string();
    assert_eq!(saved_keyring_path(&config("node", &elsewhere)), elsewhere);
}

#[test]
fn a_readable_key_start_refuses_is_malformed() {
    let dir = tempfile::tempdir().expect("temp dir");
    let keys = keyring(dir.path(), "secret");
    keys.set(PEER_KEY, &[1u8; 96]).unwrap();
    keys.set(ENCRYPTION_KEY, &[2u8; 32]).unwrap();
    let stored = stored_in(&keys).expect("inspect");

    assert_eq!(stored.present, vec![KeyKind::Peer, KeyKind::Encryption]);
    assert!(stored.readable);
    assert_eq!(stored.malformed, vec![KeyKind::Peer]);
    assert!(!stored.usable());
}

#[test]
fn a_valid_peer_key_is_usable() {
    use crypto::Key as _;
    let dir = tempfile::tempdir().expect("temp dir");
    let keys = keyring(dir.path(), "secret");
    let peer = crypto::generate_ed25519().expect("peer key");
    keys.set(PEER_KEY, peer.raw()).unwrap();
    let stored = stored_in(&keys).expect("inspect");

    assert_eq!(stored.present, vec![KeyKind::Peer]);
    assert!(stored.usable());
}
