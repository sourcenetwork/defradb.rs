use super::*;
use identity::Identity;
use keyring::Keyring;

#[test]
fn keyring_identity_roundtrips_all_supported_types_without_rotation() {
    for name in [
        "ed25519",
        "secp256k1",
        "secp256r1",
        "mldsa65",
        "ed25519-mldsa65",
    ] {
        let root = tempfile::tempdir().unwrap();
        let keyring = keyring::FileKeyring::open(root.path(), b"test-secret").unwrap();
        let first = load_or_create(&keyring, name).unwrap();
        assert_eq!(first.identity_key_type().to_string(), name);
        let encoded = keyring.get(NODE_IDENTITY_KEY).unwrap();
        assert!(encoded.starts_with(format!("{name}:").as_bytes()));

        let reopened = keyring::FileKeyring::open(root.path(), b"test-secret").unwrap();
        let loaded = load_or_create(&reopened, "not-a-key-type").unwrap();
        assert_eq!(loaded.did().unwrap(), first.did().unwrap());
        assert_eq!(reopened.get(NODE_IDENTITY_KEY).unwrap(), encoded);
    }
}

#[test]
fn legacy_key_is_migrated_without_changing_its_identity() {
    let root = tempfile::tempdir().unwrap();
    let keyring = keyring::FileKeyring::open(root.path(), b"test-secret").unwrap();
    let mut bytes = [1; 32];
    bytes[4] = b':';
    let expected = RawIdentity::from_identity_key_type(IdentityKeyType::Secp256k1, &bytes).unwrap();
    keyring.set(NODE_IDENTITY_KEY, &bytes).unwrap();

    let loaded = load_or_create(&keyring, "ed25519").unwrap();

    assert_eq!(loaded.did().unwrap(), expected.did().unwrap());
    let encoded = keyring.get(NODE_IDENTITY_KEY).unwrap();
    assert!(encoded.starts_with(b"secp256k1:"));
    assert_eq!(&encoded[b"secp256k1:".len()..], &bytes);
}

#[test]
fn invalid_stored_identity_is_not_replaced_or_exposed() {
    let root = tempfile::tempdir().unwrap();
    let keyring = keyring::FileKeyring::open(root.path(), b"test-secret").unwrap();
    for bytes in [
        b"ed25519:private-material".as_slice(),
        b"private-material:unknown",
        b"private-material",
        b"",
        &[0; 32],
    ] {
        keyring.set(NODE_IDENTITY_KEY, bytes).unwrap();
        let error = load_or_create(&keyring, "secp256k1").unwrap_err();
        assert!(!error.to_string().contains("private-material"));
        assert_eq!(keyring.get(NODE_IDENTITY_KEY).unwrap().as_slice(), bytes);
    }
}

#[test]
fn bls12381_default_type_is_a_config_error() {
    let root = tempfile::tempdir().unwrap();
    let keyring = keyring::FileKeyring::open(root.path(), b"test-secret").unwrap();
    let error = load_or_create(&keyring, "bls12381").unwrap_err();
    assert_eq!(
        error.to_string(),
        "invalid config: default-key-type must be ed25519, secp256k1, secp256r1, mldsa65, or \
         ed25519-mldsa65"
    );
    assert!(matches!(
        keyring.get(NODE_IDENTITY_KEY),
        Err(keyring::Error::NotFound(_))
    ));
}

#[test]
fn invalid_default_type_does_not_write_a_key() {
    let root = tempfile::tempdir().unwrap();
    let keyring = keyring::FileKeyring::open(root.path(), b"test-secret").unwrap();
    assert!(matches!(
        load_or_create(&keyring, "aes256"),
        Err(Error::InvalidConfig(_))
    ));
    assert!(matches!(
        keyring.get(NODE_IDENTITY_KEY),
        Err(keyring::Error::NotFound(_))
    ));
}

#[test]
fn explicit_identity_takes_precedence_without_opening_the_keyring() {
    let mut config = Config::default();
    config.datastore.default_key_type = "invalid".into();
    let explicit = Arc::new(generate("secp256r1").unwrap());

    let loaded = resolve(&config, Some(explicit.clone())).unwrap().unwrap();

    assert!(Arc::ptr_eq(&loaded, &explicit));
}

#[test]
fn disabled_keyring_only_generates_an_identity_in_development() {
    let mut config = Config::default();
    config.keyring.disabled = true;
    assert!(resolve(&config, None).unwrap().is_none());

    config.development = true;
    config.datastore.default_key_type = "ed25519".into();
    let first = resolve(&config, None).unwrap().unwrap();
    let second = resolve(&config, None).unwrap().unwrap();
    assert_eq!(first.identity_key_type(), IdentityKeyType::Ed25519);
    assert_ne!(first.did().unwrap(), second.did().unwrap());
}

/// A keyring the wizard stored an identity into just after this start looked
/// and found none: the first lookup misses, every later one sees the key.
struct StoredMeanwhile {
    inner: keyring::FileKeyring,
    looked: std::sync::atomic::AtomicBool,
}

impl Keyring for StoredMeanwhile {
    fn set(&self, name: &str, key: &[u8]) -> keyring::Result<()> {
        self.inner.set(name, key)
    }

    fn create(&self, name: &str, key: &[u8]) -> keyring::Result<()> {
        self.inner.create(name, key)
    }

    fn get(&self, name: &str) -> keyring::Result<Zeroizing<Vec<u8>>> {
        if self.looked.swap(true, std::sync::atomic::Ordering::SeqCst) {
            self.inner.get(name)
        } else {
            Err(keyring::Error::NotFound(name.to_owned()))
        }
    }

    fn delete(&self, name: &str) -> keyring::Result<()> {
        self.inner.delete(name)
    }

    fn list(&self) -> keyring::Result<Vec<String>> {
        self.inner.list()
    }
}

#[test]
fn an_identity_stored_while_starting_is_used_not_replaced() {
    let root = tempfile::tempdir().unwrap();
    let inner = keyring::FileKeyring::open(root.path(), b"test-secret").unwrap();
    let stored = generate("ed25519").unwrap();
    inner.set(NODE_IDENTITY_KEY, &encode(&stored)).unwrap();
    let keyring = StoredMeanwhile {
        inner,
        looked: std::sync::atomic::AtomicBool::new(false),
    };

    let loaded = load_or_create(&keyring, "secp256k1").unwrap();

    assert_eq!(loaded.did().unwrap(), stored.did().unwrap());
    assert_eq!(
        keyring.inner.get(NODE_IDENTITY_KEY).unwrap(),
        encode(&stored)
    );
}
