use crypto::Key;
use identity::IdentityKeyType;
use keyring::{
    FileKeyring, Keyring, ENCRYPTION_KEY, PEER_KEY, PEER_ML_DSA_KEY, PREVIOUS_ENCRYPTION_KEYS,
    SEARCHABLE_ENCRYPTION_KEY,
};

use super::{add, add_identity, check, generate, inspect, remove_unusable, Existing};
use crate::commands::wizard::step::{Held, KeyKind};

const NODE_IDENTITY_KEY: &str = "node-identity-key";

fn keyring() -> (tempfile::TempDir, FileKeyring) {
    let dir = tempfile::tempdir().expect("temp dir");
    let keyring = FileKeyring::open(dir.path(), b"secret".to_vec()).expect("file keyring");
    (dir, keyring)
}

#[test]
fn a_generated_identity_is_a_typed_secp256k1_key() {
    let (_dir, keyring) = keyring();
    generate(&keyring, KeyKind::Identity, Existing::Refuse).expect("generate");

    let stored = keyring.get(NODE_IDENTITY_KEY).expect("stored");
    assert!(stored.starts_with(b"secp256k1:"));
    assert_eq!(stored.len(), "secp256k1:".len() + 32);
}

#[test]
fn an_added_identity_is_stored_with_its_type() {
    let (_dir, keyring) = keyring();
    let key = crypto::generate_secp256r1().expect("key");
    add_identity(
        &keyring,
        IdentityKeyType::Secp256r1,
        &hex::encode(key.raw()),
        Existing::Refuse,
    )
    .expect("add");

    let stored = keyring.get(NODE_IDENTITY_KEY).expect("stored");
    assert_eq!(&stored[..b"secp256r1:".len()], b"secp256r1:");
    assert_eq!(&stored[b"secp256r1:".len()..], key.raw());
}

#[test]
fn an_identity_that_is_not_hex_is_refused() {
    let (_dir, keyring) = keyring();
    let error =
        add_identity(&keyring, IdentityKeyType::Ed25519, "xyz", Existing::Refuse).unwrap_err();

    assert!(
        error.to_string().starts_with("invalid hex key: "),
        "{error}"
    );
    assert!(keyring.get(NODE_IDENTITY_KEY).is_err());
}

#[test]
fn an_identity_of_the_wrong_size_is_refused() {
    let (_dir, keyring) = keyring();
    let error = add_identity(
        &keyring,
        IdentityKeyType::Secp256k1,
        "abcd",
        Existing::Refuse,
    )
    .unwrap_err();

    assert!(
        error
            .to_string()
            .starts_with("invalid identity: invalid secp256k1 identity key: "),
        "{error}"
    );
}

#[test]
fn generated_keys_have_the_sizes_the_node_reads() {
    let (_dir, keyring) = keyring();
    for kind in KeyKind::OPTIONAL {
        generate(&keyring, kind, Existing::Refuse).expect("generate");
    }

    assert_eq!(keyring.get(PEER_KEY).expect("peer").len(), 64);
    assert_eq!(keyring.get(ENCRYPTION_KEY).expect("encryption").len(), 32);
    assert_eq!(
        keyring
            .get(SEARCHABLE_ENCRYPTION_KEY)
            .expect("searchable")
            .len(),
        32
    );
}

#[test]
fn added_keys_are_stored_as_given() {
    let (_dir, keyring) = keyring();
    let peer = crypto::generate_ed25519().expect("key").raw().to_vec();
    let aes = [9u8; 32];
    add(
        &keyring,
        KeyKind::Peer,
        &hex::encode(&peer),
        Existing::Refuse,
    )
    .expect("peer");
    add(
        &keyring,
        KeyKind::Encryption,
        &hex::encode(aes),
        Existing::Refuse,
    )
    .expect("encryption");
    add(
        &keyring,
        KeyKind::SearchableEncryption,
        &format!(" {} ", hex::encode(aes)),
        Existing::Refuse,
    )
    .expect("searchable, with surrounding spaces");

    assert_eq!(keyring.get(PEER_KEY).expect("peer").as_slice(), peer);
    assert_eq!(keyring.get(ENCRYPTION_KEY).expect("enc").as_slice(), aes);
    assert_eq!(
        keyring
            .get(SEARCHABLE_ENCRYPTION_KEY)
            .expect("se")
            .as_slice(),
        aes
    );
}

#[test]
fn keys_of_the_wrong_length_are_refused() {
    let (_dir, keyring) = keyring();

    let peer = add(
        &keyring,
        KeyKind::Peer,
        &hex::encode([1u8; 96]),
        Existing::Refuse,
    )
    .unwrap_err();
    assert_eq!(
        peer.to_string(),
        "invalid Ed25519 key length: 96 bytes, expected 64"
    );

    let aes = add(
        &keyring,
        KeyKind::Encryption,
        &hex::encode([1u8; 16]),
        Existing::Refuse,
    )
    .unwrap_err();
    assert_eq!(
        aes.to_string(),
        "invalid AES-256 key length: 16 bytes, expected 32"
    );

    assert!(keyring.get(PEER_KEY).is_err());
    assert!(keyring.get(ENCRYPTION_KEY).is_err());
}

#[test]
fn a_hex_error_names_the_position_but_not_the_character() {
    let error = check(KeyKind::Peer, "a1q2").unwrap_err().to_string();

    assert_eq!(error, "invalid hex key: not a hex character at position 2");
    assert!(!error.contains('q'));
}

#[test]
fn no_writer_overwrites_a_stored_key_it_was_not_told_to_replace() {
    let (_dir, keyring) = keyring();
    let identity = b"secp256k1:stored-identity".to_vec();
    keyring.set(NODE_IDENTITY_KEY, &identity).unwrap();
    keyring.set(PEER_KEY, &[1u8; 64]).unwrap();
    keyring.set(ENCRYPTION_KEY, &[2u8; 32]).unwrap();
    let new_identity = crypto::generate_secp256k1().expect("key");
    let new_peer = crypto::generate_ed25519().expect("key");

    let refusals = [
        generate(&keyring, KeyKind::Identity, Existing::Refuse),
        generate(&keyring, KeyKind::Encryption, Existing::Refuse),
        add(
            &keyring,
            KeyKind::Peer,
            &hex::encode(new_peer.raw()),
            Existing::Refuse,
        ),
        add_identity(
            &keyring,
            IdentityKeyType::Secp256k1,
            &hex::encode(new_identity.raw()),
            Existing::Refuse,
        ),
    ];
    for refusal in refusals {
        let error = refusal.unwrap_err().to_string();
        assert!(
            error.starts_with("the keyring already holds the "),
            "{error}"
        );
    }

    assert_eq!(keyring.get(NODE_IDENTITY_KEY).unwrap().as_slice(), identity);
    assert_eq!(keyring.get(PEER_KEY).unwrap().as_slice(), [1u8; 64]);
    assert_eq!(keyring.get(ENCRYPTION_KEY).unwrap().as_slice(), [2u8; 32]);
}

#[test]
fn a_key_written_with_another_secret_is_not_overwritten() {
    let dir = tempfile::tempdir().expect("temp dir");
    FileKeyring::open(dir.path(), b"first".to_vec())
        .expect("file keyring")
        .set(PEER_KEY, &[1u8; 64])
        .unwrap();
    let keyring = FileKeyring::open(dir.path(), b"second".to_vec()).expect("file keyring");

    assert!(generate(&keyring, KeyKind::Peer, Existing::Refuse).is_err());
    generate(&keyring, KeyKind::Peer, Existing::Replace).expect("replace");
    assert_eq!(keyring.get(PEER_KEY).expect("readable now").len(), 64);
}

#[test]
fn a_stored_key_is_overwritten_when_told_to_replace_it() {
    let (_dir, keyring) = keyring();
    keyring.set(ENCRYPTION_KEY, &[2u8; 32]).unwrap();
    add(
        &keyring,
        KeyKind::Encryption,
        &hex::encode([9u8; 32]),
        Existing::Replace,
    )
    .expect("replace");

    assert_eq!(keyring.get(ENCRYPTION_KEY).unwrap().as_slice(), [9u8; 32]);
}

#[test]
fn replacing_the_peer_key_drops_the_ml_dsa_half_of_the_old_one() {
    let (_dir, keyring) = keyring();
    keyring.set(PEER_KEY, &[1u8; 64]).unwrap();
    keyring.set(PEER_ML_DSA_KEY, &[2u8; 32]).unwrap();

    assert!(generate(&keyring, KeyKind::Peer, Existing::Refuse).is_err());
    assert_eq!(keyring.get(PEER_ML_DSA_KEY).unwrap().as_slice(), [2u8; 32]);
    generate(&keyring, KeyKind::Peer, Existing::Replace).expect("replace");

    assert!(matches!(
        keyring.get(PEER_ML_DSA_KEY),
        Err(keyring::Error::NotFound(_))
    ));
}

#[test]
fn a_malformed_ml_dsa_half_is_found_and_removed() {
    let (_dir, keyring) = keyring();
    let peer = crypto::generate_ed25519().expect("key");
    keyring.set(PEER_KEY, peer.raw()).unwrap();
    keyring.set(PEER_ML_DSA_KEY, &[2u8; 31]).unwrap();
    assert_eq!(
        inspect(&keyring, KeyKind::Peer).unwrap(),
        Some(Held::Malformed)
    );

    remove_unusable(&keyring, KeyKind::Peer).expect("remove");

    assert_eq!(keyring.get(PEER_KEY).unwrap().as_slice(), peer.raw());
    assert!(matches!(
        keyring.get(PEER_ML_DSA_KEY),
        Err(keyring::Error::NotFound(_))
    ));
}

#[test]
fn a_bad_paste_is_reported_before_a_stored_key_is() {
    let (_dir, keyring) = keyring();
    keyring.set(PEER_KEY, &[1u8; 64]).unwrap();
    let error = add(&keyring, KeyKind::Peer, "zz", Existing::Refuse).unwrap_err();

    assert!(
        error.to_string().starts_with("invalid hex key: "),
        "{error}"
    );
}

#[test]
fn a_peer_key_whose_public_half_does_not_match_its_seed_is_refused() {
    let (_dir, keyring) = keyring();
    let mut key = crypto::generate_ed25519().expect("key").raw().to_vec();
    key[63] ^= 1;
    let error = add(
        &keyring,
        KeyKind::Peer,
        &hex::encode(&key),
        Existing::Refuse,
    )
    .unwrap_err();

    assert!(
        error.to_string().starts_with("invalid peer key: "),
        "{error}"
    );
    assert!(keyring.get(PEER_KEY).is_err());
}

#[test]
fn a_pasted_peer_key_is_checked_by_the_parser_start_loads_it_with() {
    let key = crypto::generate_ed25519().expect("key");
    let seed = crate::commands::start::p2p::peer_seed(key.raw()).expect("seed");

    assert_eq!(seed.as_slice(), &key.raw()[..32]);
    assert!(check(KeyKind::Peer, &hex::encode(key.raw())).is_ok());
    let mut wrong = key.raw().to_vec();
    wrong[40] ^= 0x80;
    assert!(crate::commands::start::p2p::peer_seed(&wrong).is_err());
    assert!(check(KeyKind::Peer, &hex::encode(&wrong)).is_err());
}

/// A keyring a node started into after the wizard looked: a lookup finds no
/// key, but the keyring holds one by the time the wizard writes.
struct StartedMeanwhile(FileKeyring);

impl Keyring for StartedMeanwhile {
    fn set(&self, name: &str, key: &[u8]) -> keyring::Result<()> {
        self.0.set(name, key)
    }

    fn create(&self, name: &str, key: &[u8]) -> keyring::Result<()> {
        self.0.create(name, key)
    }

    fn get(&self, name: &str) -> keyring::Result<zeroize::Zeroizing<Vec<u8>>> {
        Err(keyring::Error::NotFound(name.to_owned()))
    }

    fn delete(&self, name: &str) -> keyring::Result<()> {
        self.0.delete(name)
    }

    fn list(&self) -> keyring::Result<Vec<String>> {
        self.0.list()
    }
}

#[test]
fn a_key_stored_after_the_check_is_not_overwritten() {
    let (_dir, inner) = keyring();
    inner.set(PEER_KEY, &[1u8; 64]).unwrap();
    inner.set(ENCRYPTION_KEY, &[2u8; 32]).unwrap();
    let keyring = StartedMeanwhile(inner);

    assert!(matches!(
        generate(&keyring, KeyKind::Peer, Existing::Refuse),
        Err(crate::error::Error::KeyExists(_))
    ));
    assert!(matches!(
        add(
            &keyring,
            KeyKind::Encryption,
            &hex::encode([9u8; 32]),
            Existing::Refuse
        ),
        Err(crate::error::Error::KeyExists(_))
    ));
    assert_eq!(keyring.0.get(PEER_KEY).unwrap().as_slice(), [1u8; 64]);
    assert_eq!(keyring.0.get(ENCRYPTION_KEY).unwrap().as_slice(), [2u8; 32]);
}

#[test]
fn an_unreadable_key_is_removed_and_a_readable_one_kept() {
    let dir = tempfile::tempdir().expect("temp dir");
    FileKeyring::open(dir.path(), b"first".to_vec())
        .expect("file keyring")
        .set(PEER_KEY, &[1u8; 64])
        .unwrap();
    let keyring = FileKeyring::open(dir.path(), b"second".to_vec()).expect("file keyring");
    keyring.set(ENCRYPTION_KEY, &[2u8; 32]).unwrap();

    remove_unusable(&keyring, KeyKind::Peer).expect("remove");
    remove_unusable(&keyring, KeyKind::Encryption).expect("keep");
    remove_unusable(&keyring, KeyKind::SearchableEncryption).expect("absent");

    assert!(matches!(
        keyring.get(PEER_KEY),
        Err(keyring::Error::NotFound(_))
    ));
    assert_eq!(keyring.get(ENCRYPTION_KEY).unwrap().as_slice(), [2u8; 32]);
}

#[test]
fn replacing_the_encryption_key_removes_retired_keys_this_secret_cannot_read() {
    let dir = tempfile::tempdir().expect("temp dir");
    FileKeyring::open(dir.path(), b"first".to_vec())
        .expect("file keyring")
        .set(PREVIOUS_ENCRYPTION_KEYS, &[1u8; 32])
        .unwrap();
    let keyring = FileKeyring::open(dir.path(), b"second".to_vec()).expect("file keyring");

    generate(&keyring, KeyKind::Encryption, Existing::Replace).expect("generate");

    assert_eq!(keyring.get(ENCRYPTION_KEY).unwrap().len(), 32);
    assert!(matches!(
        keyring.get(PREVIOUS_ENCRYPTION_KEYS),
        Err(keyring::Error::NotFound(_))
    ));
}

#[test]
fn replacing_the_encryption_key_keeps_retired_keys_this_secret_reads() {
    let (_dir, keyring) = keyring();
    keyring.set(PREVIOUS_ENCRYPTION_KEYS, &[1u8; 32]).unwrap();

    generate(&keyring, KeyKind::Encryption, Existing::Replace).expect("generate");

    assert_eq!(
        keyring.get(PREVIOUS_ENCRYPTION_KEYS).unwrap().as_slice(),
        [1u8; 32]
    );
}

#[test]
fn removing_an_unreadable_encryption_key_removes_unreadable_retired_ones() {
    let dir = tempfile::tempdir().expect("temp dir");
    let first = FileKeyring::open(dir.path(), b"first".to_vec()).expect("file keyring");
    first.set(ENCRYPTION_KEY, &[2u8; 32]).unwrap();
    first.set(PREVIOUS_ENCRYPTION_KEYS, &[1u8; 32]).unwrap();
    let keyring = FileKeyring::open(dir.path(), b"second".to_vec()).expect("file keyring");

    remove_unusable(&keyring, KeyKind::Encryption).expect("remove");

    for name in [ENCRYPTION_KEY, PREVIOUS_ENCRYPTION_KEYS] {
        assert!(
            matches!(keyring.get(name), Err(keyring::Error::NotFound(_))),
            "{name}"
        );
    }
}

#[test]
fn a_malformed_key_is_removed_and_a_valid_one_kept() {
    let dir = tempfile::tempdir().expect("temp dir");
    let keyring = FileKeyring::open(dir.path(), b"secret".to_vec()).expect("file keyring");
    keyring.set(PEER_KEY, &[1u8; 96]).unwrap();
    keyring.set(ENCRYPTION_KEY, &[2u8; 32]).unwrap();
    keyring.set(PREVIOUS_ENCRYPTION_KEYS, &[3u8; 33]).unwrap();

    remove_unusable(&keyring, KeyKind::Peer).expect("remove");
    remove_unusable(&keyring, KeyKind::Encryption).expect("keep");

    assert!(matches!(
        keyring.get(PEER_KEY),
        Err(keyring::Error::NotFound(_))
    ));
    assert!(matches!(
        keyring.get(PREVIOUS_ENCRYPTION_KEYS),
        Err(keyring::Error::NotFound(_))
    ));
    assert_eq!(keyring.get(ENCRYPTION_KEY).unwrap().as_slice(), [2u8; 32]);
}
