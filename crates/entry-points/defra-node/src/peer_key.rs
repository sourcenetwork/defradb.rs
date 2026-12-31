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
    if read_key_file(key_file)?.is_some() {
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

    let recorded = peerstore.get_local_peer_keyring_identity().await?;
    let recorded = recorded.as_deref().map(RecordedIdentity::from_bytes);
    use crypto::{Key, PrivateKey};
    let key = match keyring.0.get(keyring::PEER_KEY) {
        Ok(bytes) => {
            crypto::Ed25519PrivateKey::from_bytes(&bytes).map_err(Error::KeyringKeyCorrupt)?
        }
        Err(keyring::Error::NotFound(_)) => {
            if recorded.is_some() {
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
    if matches!(recorded, Some(RecordedIdentity::LegacyEd25519(public_key)) if public_key != key.public_key().raw())
    {
        return Err(Error::KeyringIdentityMismatch);
    }
    let ed25519 = seed_from_slice(&key.raw()[..32])?;
    let ml_dsa = match (keyring_ml_dsa_seed(keyring)?, &recorded) {
        (Some(seed), _) => seed,
        (None, Some(RecordedIdentity::PeerId(_))) => return Err(Error::KeyringKeyMissing),
        (None, _) => create_keyring_ml_dsa_seed(keyring)?,
    };
    let seeds = PeerSeeds::new(ed25519, ml_dsa);
    let peer_id = defra_pinc::peer_id_from_seeds(&seeds)?;
    let peer_id = peer_id.as_str().as_bytes();
    match recorded {
        Some(RecordedIdentity::PeerId(recorded)) if recorded != peer_id => {
            return Err(Error::KeyringIdentityMismatch);
        }
        Some(RecordedIdentity::PeerId(_)) => {}
        Some(RecordedIdentity::LegacyEd25519(_)) | None => {
            peerstore.set_local_peer_keyring_identity(peer_id).await?;
        }
    }
    Ok(seeds)
}

/// The keyring identity a store records.
enum RecordedIdentity<'store> {
    /// The 32-byte Ed25519 public key that builds before the independent
    /// ML-DSA-65 seed recorded. It names one half, so the next start
    /// completes the pair once and records the peer id.
    LegacyEd25519(&'store [u8]),
    /// The hybrid peer id's text, which commits to both public keys.
    PeerId(&'store [u8]),
}

impl<'store> RecordedIdentity<'store> {
    fn from_bytes(bytes: &'store [u8]) -> Self {
        match bytes.len() {
            32 => Self::LegacyEd25519(bytes),
            _ => Self::PeerId(bytes),
        }
    }
}

/// Load the node's peer seeds, creating them on first start.
///
/// A node that predates the stored key keeps the identity it had: its key
/// file, when one is named and exists, is imported once, with both halves
/// when it holds both. `key_file` is only ever read.
pub(crate) async fn load_or_create(
    peerstore: &Peerstore,
    key_file: Option<&Path>,
) -> Result<PeerSeeds> {
    if peerstore.get_local_peer_keyring_identity().await?.is_some() {
        return Err(Error::PeerKeyringRequired);
    }
    let (ed25519, imported_ml_dsa, imported) = match peerstore
        .get_local_peer_key()
        .await
        .map_err(Error::PeerKeyRead)?
    {
        Some(bytes) => (
            seed_from_slice(&bytes).map_err(Error::StoredPeerKeyCorrupt)?,
            None,
            false,
        ),
        None => match read_key_file(key_file)? {
            Some((ed25519, ml_dsa)) => (ed25519, ml_dsa, true),
            None => (generate()?, None, true),
        },
    };
    let stored_ml_dsa = peerstore
        .get_local_peer_ml_dsa_seed()
        .await
        .map_err(Error::PeerKeyRead)?;
    let (ml_dsa, stored) = match (imported_ml_dsa, stored_ml_dsa) {
        (Some(seed), _) => (seed, false),
        (None, Some(bytes)) => (
            ml_dsa_seed_from_slice(&bytes).map_err(Error::StoredMlDsaSeedCorrupt)?,
            !imported,
        ),
        (None, None) => (generate_ml_dsa_seed()?, false),
    };
    if !stored {
        peerstore
            .set_local_peer_seeds(ed25519.as_slice(), ml_dsa.as_slice())
            .await
            .map_err(Error::PeerKeyStore)?;
    }
    Ok(PeerSeeds::new(ed25519, ml_dsa))
}

fn keyring_ml_dsa_seed(keyring: &crate::PeerKeyring) -> Result<Option<Seed>> {
    match keyring.0.get(keyring::PEER_ML_DSA_KEY) {
        Ok(bytes) => ml_dsa_seed_from_slice(&bytes)
            .map(Some)
            .map_err(Error::KeyringMlDsaSeedCorrupt),
        Err(keyring::Error::NotFound(_)) => Ok(None),
        Err(error) => Err(Error::KeyringRead(error)),
    }
}

fn create_keyring_ml_dsa_seed(keyring: &crate::PeerKeyring) -> Result<Seed> {
    let seed = generate_ml_dsa_seed()?;
    match keyring.0.create(keyring::PEER_ML_DSA_KEY, seed.as_slice()) {
        Ok(()) => Ok(seed),
        Err(keyring::Error::AlreadyExists(_)) => {
            keyring_ml_dsa_seed(keyring)?.ok_or(Error::KeyringKeyMissing)
        }
        Err(error) => Err(Error::KeyringPersist(error)),
    }
}

/// The seeds of the peer key file at `path`: the Ed25519 seed, then the
/// ML-DSA-65 seed when the file holds the 64-byte pair a
/// [`PeerKeySource::File`](crate::config::PeerKeySource::File) node writes.
fn read_key_file(path: Option<&Path>) -> Result<Option<(Seed, Option<Seed>)>> {
    let Some(path) = path else {
        return Ok(None);
    };
    match std::fs::read(path) {
        Ok(bytes) => {
            let bytes = Zeroizing::new(bytes);
            let (ed25519, ml_dsa) = match bytes.len() {
                64 => (&bytes[..32], Some(&bytes[32..])),
                _ => (bytes.as_slice(), None),
            };
            seed_from_slice(ed25519)
                .and_then(|ed25519| Ok((ed25519, ml_dsa.map(seed_from_slice).transpose()?)))
                .map(Some)
                .map_err(|source| Error::PeerKeyFileCorrupt {
                    path: path.to_path_buf(),
                    source,
                })
        }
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

fn ml_dsa_seed_from_slice(bytes: &[u8]) -> Result<Seed, MlDsaSeedLength> {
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

    /// The file a node that loads its key from a file writes, named by a node
    /// that keeps its key in the store.
    #[test]
    #[mantra_macros::req_test("defra.net.peers.pinc_hybrid_identity")]
    fn a_hybrid_key_file_is_imported_with_both_halves() {
        workers::block_on(async {
            let peerstore = peerstore();
            let dir = tempfile::tempdir().unwrap();
            let path = dir.path().join("node.key");
            let mut pair = [7u8; 64];
            pair[32..].fill(8);
            std::fs::write(&path, pair).unwrap();

            let imported = load_or_create(&peerstore, Some(&path)).await.unwrap();
            assert_eq!(imported, PeerSeeds::from_arrays([7; 32], [8; 32]));
            assert_eq!(load_or_create(&peerstore, None).await.unwrap(), imported);
        })
        .unwrap()
    }

    #[test]
    fn a_wrong_length_stored_ml_dsa_seed_fails_instead_of_regenerating() {
        workers::block_on(async {
            let peerstore = peerstore();
            peerstore
                .set_local_peer_seeds(&[7; 32], b"short")
                .await
                .unwrap();

            assert!(matches!(
                load_or_create(&peerstore, None).await,
                Err(Error::StoredMlDsaSeedCorrupt(_))
            ));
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
    #[mantra_macros::req_test("defra.net.peers.pinc_hybrid_identity")]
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
