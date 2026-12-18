//! The node's two peer seeds: the Ed25519 and ML-DSA-65 halves of its pinc identity.
//!
//! An application keyring keeps new peer keys outside the database. Without
//! one, the existing peerstore-backed identity remains supported.

use std::path::Path;

use crate::error::{Error, MlDsaSeedLength, Result, SeedLength};
use defra_pinc::{generate_ml_dsa_seed, PeerSeeds};
use storage::stores::Peerstore;
use zeroize::Zeroizing;

/// Replicator slot where builds before pinc kept their libp2p keypair. pinc
/// never reads it, and a keyring cannot take it over: the application moves
/// the key itself, as [`crate::PeerKeyring`] says.
pub(crate) const LEGACY_LIBP2P_KEY_ID: &str = "__local_p2p_identity__";

pub(crate) type Seed = Zeroizing<[u8; 32]>;

/// The node's peer seeds for this start: the caller's start key as given,
/// else the keyring's, else the store's (`proofs/tla/PeerKeyLoad.tla`).
pub(crate) async fn load_with_keyring(
    peerstore: &Peerstore,
    key_file: Option<&Path>,
    keyring: Option<&crate::PeerKeyring>,
    start_key: Option<&crate::StartPeerKey>,
) -> Result<PeerSeeds> {
    if let Some(start_key) = start_key {
        return start_key.seeds();
    }
    let Some(keyring) = keyring else {
        return load_or_create(peerstore, key_file).await;
    };
    if peerstore.get_local_peer_key().await?.is_some() {
        return Err(Error::PlaintextPeerKey);
    }
    if key_file_seed(key_file).await?.is_some() {
        return Err(Error::PlaintextPeerKeyFile(
            key_file.expect("existing key file").to_path_buf(),
        ));
    }
    if peerstore
        .get_replicator(LEGACY_LIBP2P_KEY_ID)
        .await?
        .is_some()
    {
        return Err(Error::PlaintextLegacyKey(LEGACY_LIBP2P_KEY_ID));
    }

    let expected = peerstore.get_local_peer_keyring_identity().await?;
    use crypto::{Key, PrivateKey};
    let key = match keyring.0.get(keyring::PEER_KEY) {
        Ok(bytes) => {
            crypto::Ed25519PrivateKey::from_bytes(&bytes).map_err(Error::KeyringKeyCorrupt)?
        }
        Err(keyring::Error::NotFound(_)) => {
            if expected.is_some() {
                return Err(Error::KeyringKeyMissing);
            }
            let key = crypto::generate_ed25519().map_err(Error::PeerKeyGenerate)?;
            keyring
                .0
                .set(keyring::PEER_KEY, key.raw())
                .map_err(Error::KeyringPersist)?;
            key
        }
        Err(error) => return Err(Error::KeyringRead(error)),
    };
    let public_key = key.public_key();
    if expected
        .as_ref()
        .is_some_and(|expected| expected.as_ref() != public_key.raw())
    {
        return Err(Error::KeyringIdentityMismatch);
    }
    let ed25519 = seed_from_slice(&key.raw()[..32])?;
    let ml_dsa = keyring_ml_dsa_seed(keyring)?;
    if expected.is_none() {
        peerstore
            .set_local_peer_keyring_identity(public_key.raw())
            .await?
    }
    Ok(PeerSeeds::new(ed25519, ml_dsa))
}

/// Load the node's peer seeds, creating them on first start.
///
/// A node that predates the stored key keeps the identity it had: its key
/// file, when one is named and exists, is imported once. `key_file` is only
/// ever read.
pub(crate) async fn load_or_create(
    peerstore: &Peerstore,
    key_file: Option<&Path>,
) -> Result<PeerSeeds> {
    if peerstore.get_local_peer_keyring_identity().await?.is_some() {
        return Err(Error::PeerKeyringRequired);
    }
    let (ed25519, store_ed25519) = match peerstore
        .get_local_peer_key()
        .await
        .map_err(Error::PeerKeyRead)?
    {
        Some(bytes) => (
            seed_from_slice(&bytes).map_err(Error::StoredPeerKeyCorrupt)?,
            false,
        ),
        None => {
            let seed = match key_file_seed(key_file).await? {
                Some(seed) => seed,
                None => generate()?,
            };
            (seed, true)
        }
    };
    let ml_dsa = match peerstore
        .get_local_peer_ml_dsa_seed()
        .await
        .map_err(Error::PeerKeyRead)?
    {
        Some(bytes) => ml_dsa_seed_from_slice(&bytes).map_err(Error::StoredMlDsaSeedCorrupt)?,
        None => {
            let seed = generate_ml_dsa_seed()?;
            peerstore
                .set_local_peer_ml_dsa_seed(seed.as_slice())
                .await
                .map_err(Error::PeerKeyStore)?;
            seed
        }
    };
    if store_ed25519 {
        peerstore
            .set_local_peer_key(ed25519.as_slice())
            .await
            .map_err(Error::PeerKeyStore)?;
    }
    Ok(PeerSeeds::new(ed25519, ml_dsa))
}

fn keyring_ml_dsa_seed(keyring: &crate::PeerKeyring) -> Result<Zeroizing<[u8; 32]>> {
    use keyring::PEER_ML_DSA_KEY;

    match keyring.0.get(PEER_ML_DSA_KEY) {
        Ok(bytes) => ml_dsa_seed_from_slice(&bytes).map_err(Error::KeyringMlDsaSeedCorrupt),
        Err(keyring::Error::NotFound(_)) => {
            let seed = generate_ml_dsa_seed()?;
            match keyring.0.create(PEER_ML_DSA_KEY, seed.as_slice()) {
                Ok(()) => Ok(seed),
                Err(keyring::Error::AlreadyExists(_)) => {
                    let stored = keyring.0.get(PEER_ML_DSA_KEY).map_err(Error::KeyringRead)?;
                    ml_dsa_seed_from_slice(&stored).map_err(Error::KeyringMlDsaSeedCorrupt)
                }
                Err(error) => Err(Error::KeyringPersist(error)),
            }
        }
        Err(error) => Err(Error::KeyringRead(error)),
    }
}

async fn key_file_seed(path: Option<&Path>) -> Result<Option<Seed>> {
    let Some(path) = path else {
        return Ok(None);
    };
    match std::fs::read(path) {
        Ok(bytes) => seed_from_slice(&Zeroizing::new(bytes))
            .map_err(|source| Error::PeerKeyFileCorrupt {
                path: path.to_path_buf(),
                source,
            })
            .map(Some),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(Error::PeerKeyFileRead {
            path: path.to_path_buf(),
            source: error,
        }),
    }
}

fn generate() -> Result<Seed> {
    use crypto::Key;

    let key = crypto::generate_ed25519().map_err(Error::PeerKeyGenerate)?;
    Ok(seed_from_slice(&key.raw()[..32])?)
}

fn seed_from_slice(bytes: &[u8]) -> Result<Seed, SeedLength> {
    let seed: [u8; 32] = bytes.try_into().map_err(|_| SeedLength(bytes.len()))?;
    Ok(Zeroizing::new(seed))
}

fn ml_dsa_seed_from_slice(
    bytes: &[u8],
) -> std::result::Result<Zeroizing<[u8; 32]>, MlDsaSeedLength> {
    let seed: [u8; 32] = bytes.try_into().map_err(|_| MlDsaSeedLength(bytes.len()))?;
    Ok(Zeroizing::new(seed))
}

#[cfg(test)]
#[path = "../tests/unit/peer_keyring.rs"]
mod keyring_tests;

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use super::*;

    fn peerstore() -> Peerstore {
        Peerstore::new(Arc::new(storage::RegolithStore::in_memory().unwrap()))
    }

    #[test]
    fn created_key_is_reused() {
        workers::block_on(async {
            let peerstore = peerstore();

            let first = load_or_create(&peerstore, None).await.unwrap();
            let second = load_or_create(&peerstore, None).await.unwrap();

            assert_eq!(first, second);
        })
        .unwrap()
    }

    #[test]
    fn key_file_is_imported_once_and_left_untouched() {
        workers::block_on(async {
            let peerstore = peerstore();
            let dir = tempfile::tempdir().unwrap();
            let path = dir.path().join("node.key");
            std::fs::write(&path, [7u8; 32]).unwrap();

            let imported = load_or_create(&peerstore, Some(&path)).await.unwrap();
            assert_eq!(imported.ed25519().as_slice(), &[7u8; 32]);
            assert_ne!(
                imported.ml_dsa().as_slice(),
                imported.ed25519().as_slice(),
                "the key file supplies no ML-DSA seed, so an independent one is generated"
            );
            assert_eq!(std::fs::read(&path).unwrap(), [7u8; 32]);

            std::fs::remove_file(&path).unwrap();
            let reloaded = load_or_create(&peerstore, Some(&path)).await.unwrap();
            assert_eq!(reloaded, imported);
        })
        .unwrap()
    }

    #[test]
    fn missing_key_file_is_not_created() {
        workers::block_on(async {
            let peerstore = peerstore();
            let dir = tempfile::tempdir().unwrap();
            let path = dir.path().join("node.key");

            load_or_create(&peerstore, Some(&path)).await.unwrap();

            assert!(!path.exists());
        })
        .unwrap()
    }

    #[test]
    fn corrupt_stored_key_fails_instead_of_regenerating() {
        workers::block_on(async {
            let peerstore = peerstore();
            peerstore.set_local_peer_key(b"short").await.unwrap();

            assert!(load_or_create(&peerstore, None).await.is_err());
        })
        .unwrap()
    }

    #[test]
    fn a_legacy_ed25519_peerstore_key_gets_one_stable_ml_dsa_seed() {
        workers::block_on(async {
            let peerstore = peerstore();
            peerstore.set_local_peer_key(&[7u8; 32]).await.unwrap();

            let first = load_or_create(&peerstore, None).await.unwrap();
            let second = load_or_create(&peerstore, None).await.unwrap();

            assert_eq!(first, second);
            assert_eq!(first.ed25519().as_slice(), &[7u8; 32]);
            assert_ne!(first.ml_dsa().as_slice(), first.ed25519().as_slice());
            assert_eq!(
                peerstore
                    .get_local_peer_ml_dsa_seed()
                    .await
                    .unwrap()
                    .unwrap()
                    .as_ref(),
                first.ml_dsa().as_slice()
            );
        })
        .unwrap()
    }

    #[test]
    fn corrupt_key_file_fails() {
        workers::block_on(async {
            let peerstore = peerstore();
            let dir = tempfile::tempdir().unwrap();
            let path = dir.path().join("node.key");
            std::fs::write(&path, b"short").unwrap();

            assert!(load_or_create(&peerstore, Some(&path)).await.is_err());
        })
        .unwrap()
    }
}
