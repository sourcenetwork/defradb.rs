use std::sync::Arc;

use super::*;
use keyring::Keyring;

#[test]
fn keyring_marker_rejects_missing_and_replaced_backends() {
    workers::block_on(async {
        use crypto::Key;

        let peerstore = store();
        let dir = tempfile::tempdir().unwrap();
        let backend = Arc::new(keyring::FileKeyring::open(dir.path(), b"password").unwrap());
        let keyring = crate::PeerKeyring::new(backend.clone());
        let seed = load_with_keyring(&peerstore, None, Some(&keyring), None)
            .await
            .unwrap();
        assert!(load_with_keyring(&peerstore, None, None, None)
            .await
            .unwrap_err()
            .to_string()
            .contains("requires its application-owned peer keyring"));
        assert!(peerstore.get_local_peer_key().await.unwrap().is_none());
        let original = backend.get(keyring::PEER_KEY).unwrap();
        backend.delete(keyring::PEER_KEY).unwrap();
        assert!(load_with_keyring(&peerstore, None, Some(&keyring), None)
            .await
            .is_err());
        assert!(matches!(
            backend.get(keyring::PEER_KEY),
            Err(keyring::Error::NotFound(_))
        ));
        backend
            .set(keyring::PEER_KEY, crypto::generate_ed25519().unwrap().raw())
            .unwrap();
        assert!(load_with_keyring(&peerstore, None, Some(&keyring), None)
            .await
            .unwrap_err()
            .to_string()
            .contains("does not match"));
        backend.set(keyring::PEER_KEY, &original).unwrap();
        assert_eq!(
            load_with_keyring(&peerstore, None, Some(&keyring), None)
                .await
                .unwrap(),
            seed
        );
    })
    .unwrap()
}

fn store() -> Peerstore {
    Peerstore::new(Arc::new(storage::RegolithStore::in_memory().unwrap()))
}

#[test]
fn keyring_identity_survives_reopen_without_plaintext_peerstore_key() {
    workers::block_on(async {
        let dir = tempfile::tempdir().unwrap();
        let peerstore = store();
        let first = {
            let keyring = crate::PeerKeyring::new(Arc::new(
                keyring::FileKeyring::open(dir.path(), b"test-password").unwrap(),
            ));
            load_with_keyring(&peerstore, None, Some(&keyring), None)
                .await
                .unwrap()
        };
        assert!(peerstore.get_local_peer_key().await.unwrap().is_none());
        let reopened = keyring::FileKeyring::open(dir.path(), b"test-password").unwrap();
        assert_eq!(reopened.get(keyring::PEER_KEY).unwrap().len(), 64);
        assert_eq!(reopened.get(keyring::PEER_ML_DSA_KEY).unwrap().len(), 32);
        let keyring = crate::PeerKeyring::new(Arc::new(reopened));
        assert_eq!(
            first,
            load_with_keyring(&peerstore, None, Some(&keyring), None)
                .await
                .unwrap()
        );
        assert!(peerstore.get_local_peer_key().await.unwrap().is_none());
    })
    .unwrap()
}

#[test]
fn existing_plaintext_identity_is_not_replaced() {
    workers::block_on(async {
        let dir = tempfile::tempdir().unwrap();
        let peerstore = store();
        peerstore.set_local_peer_key(&[7; 32]).await.unwrap();
        let backend = Arc::new(keyring::FileKeyring::open(dir.path(), b"test-password").unwrap());
        let keyring = crate::PeerKeyring::new(backend.clone());
        let error = load_with_keyring(&peerstore, None, Some(&keyring), None)
            .await
            .unwrap_err();
        assert!(error.to_string().contains("explicit keyring migration"));
        assert_eq!(
            peerstore
                .get_local_peer_key()
                .await
                .unwrap()
                .unwrap()
                .as_ref(),
            &[7; 32]
        );
        assert!(matches!(
            backend.get(keyring::PEER_KEY),
            Err(keyring::Error::NotFound(_))
        ));
    })
    .unwrap()
}

#[test]
fn corrupt_keyring_key_is_not_regenerated() {
    workers::block_on(async {
        let dir = tempfile::tempdir().unwrap();
        let peerstore = store();
        let backend = Arc::new(keyring::FileKeyring::open(dir.path(), b"test-password").unwrap());
        backend.set(keyring::PEER_KEY, b"corrupt").unwrap();
        let keyring = crate::PeerKeyring::new(backend.clone());
        assert!(load_with_keyring(&peerstore, None, Some(&keyring), None)
            .await
            .is_err());
        assert_eq!(
            backend.get(keyring::PEER_KEY).unwrap().as_slice(),
            b"corrupt"
        );
        assert!(peerstore.get_local_peer_key().await.unwrap().is_none());
    })
    .unwrap()
}

#[test]
#[mantra_macros::req_test("defra.net.peers.pinc_hybrid_identity")]
fn a_keyring_with_only_an_ed25519_key_gets_one_stable_ml_dsa_seed() {
    workers::block_on(async {
        use crypto::Key;

        let dir = tempfile::tempdir().unwrap();
        let peerstore = store();
        let backend = Arc::new(keyring::FileKeyring::open(dir.path(), b"test-password").unwrap());
        let ed25519 = crypto::generate_ed25519().unwrap();
        backend.set(keyring::PEER_KEY, ed25519.raw()).unwrap();
        let keyring = crate::PeerKeyring::new(backend.clone());

        let first = load_with_keyring(&peerstore, None, Some(&keyring), None)
            .await
            .unwrap();
        let second = load_with_keyring(&peerstore, None, Some(&keyring), None)
            .await
            .unwrap();

        assert_eq!(first, second);
        assert_eq!(first.ed25519().as_slice(), &ed25519.raw()[..32]);
        assert_eq!(backend.get(keyring::PEER_ML_DSA_KEY).unwrap().len(), 32);
        assert_ne!(first.ml_dsa().as_slice(), first.ed25519().as_slice());
    })
    .unwrap()
}

/// `proofs/tla/PeerKeyLoad.tla` INV_KeyringIdentityStable: once a start has
/// recorded the pair, a keyring that lost or changed its ML-DSA-65 half is
/// refused as one that lost or changed its Ed25519 half is.
#[test]
#[mantra_macros::req_test("defra.net.peers.pinc_hybrid_identity")]
fn a_recorded_identity_refuses_a_missing_or_replaced_ml_dsa_seed() {
    workers::block_on(async {
        let dir = tempfile::tempdir().unwrap();
        let peerstore = store();
        let backend = Arc::new(keyring::FileKeyring::open(dir.path(), b"password").unwrap());
        let keyring = crate::PeerKeyring::new(backend.clone());
        let first = load_with_keyring(&peerstore, None, Some(&keyring), None)
            .await
            .unwrap();

        backend.delete(keyring::PEER_ML_DSA_KEY).unwrap();
        assert!(matches!(
            load_with_keyring(&peerstore, None, Some(&keyring), None).await,
            Err(Error::KeyringKeyMissing)
        ));
        assert!(matches!(
            backend.get(keyring::PEER_ML_DSA_KEY),
            Err(keyring::Error::NotFound(_))
        ));

        backend.set(keyring::PEER_ML_DSA_KEY, &[9; 32]).unwrap();
        assert!(matches!(
            load_with_keyring(&peerstore, None, Some(&keyring), None).await,
            Err(Error::KeyringIdentityMismatch)
        ));

        backend.set(keyring::PEER_ML_DSA_KEY, b"short").unwrap();
        assert!(matches!(
            load_with_keyring(&peerstore, None, Some(&keyring), None).await,
            Err(Error::KeyringMlDsaSeedCorrupt(_))
        ));

        backend
            .set(keyring::PEER_ML_DSA_KEY, first.ml_dsa().as_slice())
            .unwrap();
        assert_eq!(
            load_with_keyring(&peerstore, None, Some(&keyring), None)
                .await
                .unwrap(),
            first
        );
    })
    .unwrap()
}

/// A store an earlier build started records only the Ed25519 public key: the
/// first start here completes the pair and records it, and no later one does.
#[test]
#[mantra_macros::req_test("defra.net.peers.pinc_hybrid_identity")]
fn a_recorded_ed25519_identity_is_upgraded_once() {
    workers::block_on(async {
        use crypto::{Key, PrivateKey};

        let dir = tempfile::tempdir().unwrap();
        let peerstore = store();
        let backend = Arc::new(keyring::FileKeyring::open(dir.path(), b"password").unwrap());
        let keyring = crate::PeerKeyring::new(backend.clone());
        let (original, other) = (
            crypto::generate_ed25519().unwrap(),
            crypto::generate_ed25519().unwrap(),
        );
        peerstore
            .set_local_peer_keyring_identity(original.public_key().raw())
            .await
            .unwrap();

        backend.set(keyring::PEER_KEY, other.raw()).unwrap();
        assert!(matches!(
            load_with_keyring(&peerstore, None, Some(&keyring), None).await,
            Err(Error::KeyringIdentityMismatch)
        ));
        assert!(matches!(
            backend.get(keyring::PEER_ML_DSA_KEY),
            Err(keyring::Error::NotFound(_))
        ));

        backend.set(keyring::PEER_KEY, original.raw()).unwrap();
        let first = load_with_keyring(&peerstore, None, Some(&keyring), None)
            .await
            .unwrap();
        assert_eq!(
            peerstore
                .get_local_peer_keyring_identity()
                .await
                .unwrap()
                .unwrap()
                .as_ref(),
            defra_pinc::peer_id_from_seeds(&first)
                .unwrap()
                .as_str()
                .as_bytes()
        );
        backend.delete(keyring::PEER_ML_DSA_KEY).unwrap();
        assert!(matches!(
            load_with_keyring(&peerstore, None, Some(&keyring), None).await,
            Err(Error::KeyringKeyMissing)
        ));
    })
    .unwrap()
}

struct FailingKeyring {
    fail_read: bool,
}

#[test]
fn legacy_key_files_are_preserved_and_require_migration() {
    workers::block_on(async {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("node.key");
        for length in [32, 64] {
            std::fs::write(&path, vec![7; length]).unwrap();
            let peerstore = store();
            let keyring = crate::PeerKeyring::new(Arc::new(FailingKeyring { fail_read: true }));
            let error = load_with_keyring(&peerstore, Some(&path), Some(&keyring), None)
                .await
                .unwrap_err();
            assert!(error.to_string().contains("explicit keyring migration"));
            assert_eq!(std::fs::read(&path).unwrap(), vec![7; length]);
            assert!(peerstore.get_local_peer_key().await.unwrap().is_none());
        }
    })
    .unwrap()
}

#[test]
fn legacy_libp2p_key_requires_migration_even_without_that_transport() {
    workers::block_on(async {
        let peerstore = store();
        peerstore
            .create_replicator(LEGACY_LIBP2P_KEY_ID, b"legacy-key")
            .await
            .unwrap();
        let keyring = crate::PeerKeyring::new(Arc::new(FailingKeyring { fail_read: true }));
        let error = load_with_keyring(&peerstore, None, Some(&keyring), None)
            .await
            .unwrap_err();
        assert!(error.to_string().contains("explicit keyring migration"));
        assert_eq!(
            peerstore
                .get_replicator(LEGACY_LIBP2P_KEY_ID)
                .await
                .unwrap()
                .unwrap()
                .as_ref(),
            b"legacy-key"
        );
        assert!(peerstore.get_local_peer_key().await.unwrap().is_none());
    })
    .unwrap()
}

impl Keyring for FailingKeyring {
    fn get(&self, name: &str) -> keyring::Result<Zeroizing<Vec<u8>>> {
        if self.fail_read {
            Err(keyring::Error::SystemKeyring("locked".into()))
        } else {
            Err(keyring::Error::NotFound(name.into()))
        }
    }

    fn set(&self, _: &str, _: &[u8]) -> keyring::Result<()> {
        assert!(
            !self.fail_read,
            "read failure must not create a replacement key"
        );
        Err(keyring::Error::SystemKeyring("unwritable".into()))
    }

    fn delete(&self, _: &str) -> keyring::Result<()> {
        unreachable!()
    }
    fn list(&self) -> keyring::Result<Vec<String>> {
        unreachable!()
    }
}

#[test]
fn keyring_errors_never_fall_back_to_plaintext_storage() {
    workers::block_on(async {
        for fail_read in [true, false] {
            let peerstore = store();
            let keyring = crate::PeerKeyring::new(Arc::new(FailingKeyring { fail_read }));
            assert!(load_with_keyring(&peerstore, None, Some(&keyring), None)
                .await
                .is_err());
            assert!(peerstore.get_local_peer_key().await.unwrap().is_none());
        }
    })
    .unwrap()
}

/// `proofs/tla/PeerKeyLoad.tla` INV_StartKeyStarts and INV_PlainKeyStable: a
/// start key starts a store that holds a plaintext key, is used as given,
/// and leaves the store as it was, so the next plain start uses the store's
/// own key again.
#[test]
fn a_start_key_is_used_as_given_and_leaves_a_plain_store_as_it_was() {
    workers::block_on(async {
        let peerstore = store();
        let plain = load_with_keyring(&peerstore, None, None, None)
            .await
            .unwrap();
        let (ed25519, ml_dsa) = ([7u8; 32], [8u8; 32]);
        let start_key = crate::StartPeerKey::from_seed_pair(ed25519, ml_dsa);

        let used = load_with_keyring(&peerstore, None, None, Some(&start_key))
            .await
            .unwrap();
        assert_eq!(
            used,
            defra_pinc::PeerSeeds::from_arrays(ed25519, ml_dsa),
            "both halves of the start key are used as given"
        );
        assert!(peerstore
            .get_local_peer_keyring_identity()
            .await
            .unwrap()
            .is_none());
        assert_eq!(
            load_with_keyring(&peerstore, None, None, None)
                .await
                .unwrap(),
            plain,
            "a plain start after it uses the store's own key"
        );
    })
    .unwrap()
}

/// `proofs/tla/PeerKeyLoad.tla` INV_StartKeyLeavesNoMark: a start key starts
/// a store that records a keyring identity, without changing it, so the
/// keyring keeps working and a plain start is refused just as before.
#[test]
fn a_start_key_starts_a_keyring_store_without_changing_it() {
    workers::block_on(async {
        use crypto::Key;

        let peerstore = store();
        let dir = tempfile::tempdir().unwrap();
        let keyring = crate::PeerKeyring::new(Arc::new(
            keyring::FileKeyring::open(dir.path(), b"password").unwrap(),
        ));
        let pinned = load_with_keyring(&peerstore, None, Some(&keyring), None)
            .await
            .unwrap();
        let identity = peerstore.get_local_peer_keyring_identity().await.unwrap();
        let start_key = crate::StartPeerKey::from_ed25519_private_key(
            crypto::generate_ed25519().unwrap().raw(),
        )
        .unwrap();

        assert!(load_with_keyring(&peerstore, None, None, Some(&start_key))
            .await
            .is_ok());
        assert_eq!(
            peerstore.get_local_peer_keyring_identity().await.unwrap(),
            identity,
            "the recorded identity is unchanged"
        );
        assert_eq!(
            load_with_keyring(&peerstore, None, Some(&keyring), None)
                .await
                .unwrap(),
            pinned
        );
        assert!(load_with_keyring(&peerstore, None, None, None)
            .await
            .is_err());
    })
    .unwrap()
}

#[test]
fn a_start_key_must_be_an_ed25519_private_key() {
    assert!(crate::StartPeerKey::from_ed25519_private_key(&[1, 2, 3]).is_err());
}

#[test]
#[mantra_macros::req_test("defra.net.peers.pinc_hybrid_identity")]
fn a_start_key_is_64_ed25519_bytes_or_96_hybrid_bytes() {
    use crypto::Key;

    let ed25519 = crypto::generate_ed25519().unwrap();
    let hybrid = [ed25519.raw(), &[8; 32]].concat();
    let start_key = crate::StartPeerKey::from_private_key(&hybrid).unwrap();
    let seeds = start_key.seeds().unwrap();
    assert_eq!(seeds.ed25519().as_slice(), &ed25519.raw()[..32]);
    assert_eq!(seeds.ml_dsa().as_slice(), &[8; 32]);
    assert_eq!(start_key.seeds().unwrap(), seeds);

    // An Ed25519-only start key names no ML-DSA-65 half, so each start makes one.
    let start_key = crate::StartPeerKey::from_private_key(ed25519.raw()).unwrap();
    let (first, second) = (start_key.seeds().unwrap(), start_key.seeds().unwrap());
    assert_eq!(first.ed25519(), second.ed25519());
    assert_ne!(first.ml_dsa(), second.ml_dsa());

    let mut wrong_public_half = hybrid.clone();
    wrong_public_half[63] ^= 1;
    let refused = [0, 32, 63, 65, 95, 97]
        .map(|length| [hybrid.as_slice(), &[0]].concat()[..length].to_vec())
        .into_iter()
        .chain([wrong_public_half]);
    for bytes in refused {
        let error = crate::StartPeerKey::from_private_key(&bytes).unwrap_err();
        assert!(
            matches!(error, Error::InvalidStartPeerKey(_)),
            "{} bytes: {error}",
            bytes.len()
        );
        assert!(error.to_string().starts_with("invalid p2p private key: "));
    }
}
