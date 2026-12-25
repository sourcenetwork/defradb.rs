//! The node's peer key.

use tracing::info;
use zeroize::Zeroizing;

use super::node::Node;
use crate::config::Config;
use crate::error::{Error, Result};

impl Node {
    /// Load both pinc peer seeds from the keyring, or generate and store
    /// either seed when it is absent.
    ///
    /// The keyring holds the 64-byte Ed25519 key under `peer-key` and the
    /// independent 32-byte ML-DSA-65 seed under `peer-key-ml-dsa`.
    pub(super) fn init_peer_key(config: &Config) -> Result<defra_pinc::PeerSeeds> {
        let kr = crate::commands::open_keyring(config)?;
        load_or_create_peer_seeds(kr.as_ref())
    }
}

fn load_or_create_peer_seeds(kr: &dyn keyring::Keyring) -> Result<defra_pinc::PeerSeeds> {
    use keyring::{PEER_KEY, PEER_ML_DSA_KEY};

    let ed25519 = match kr.get(PEER_KEY) {
        Ok(key_bytes) => {
            info!("Loaded existing peer key from keyring");
            peer_seed(&key_bytes)
        }
        Err(keyring::Error::NotFound(_)) => {
            info!("Generating new peer key");
            use crypto::Key;
            let private_key = crypto::generate_ed25519()
                .map_err(|e| Error::Keyring(format!("failed to generate peer key: {}", e)))?;
            let key_bytes = private_key.raw();

            match kr.create(PEER_KEY, key_bytes) {
                Ok(()) => peer_seed(key_bytes),
                // Another process (the wizard, another start) stored one
                // first: that one is the node's peer key.
                Err(keyring::Error::AlreadyExists(_)) => {
                    let stored = kr
                        .get(PEER_KEY)
                        .map_err(|e| Error::Keyring(e.to_string()))?;
                    peer_seed(&stored)
                }
                Err(e) => Err(Error::Keyring(e.to_string())),
            }
        }
        Err(e) => Err(Error::Keyring(e.to_string())),
    }?;
    let ml_dsa = match kr.get(PEER_ML_DSA_KEY) {
        Ok(bytes) => ml_dsa_seed(&bytes)?,
        Err(keyring::Error::NotFound(_)) => {
            let seed = defra_pinc::generate_ml_dsa_seed()?;
            match kr.create(PEER_ML_DSA_KEY, seed.as_slice()) {
                Ok(()) => seed,
                Err(keyring::Error::AlreadyExists(_)) => {
                    let stored = kr
                        .get(PEER_ML_DSA_KEY)
                        .map_err(|e| Error::Keyring(e.to_string()))?;
                    ml_dsa_seed(&stored)?
                }
                Err(e) => return Err(Error::Keyring(e.to_string())),
            }
        }
        Err(e) => return Err(Error::Keyring(e.to_string())),
    };
    Ok(defra_pinc::PeerSeeds::new(ed25519, ml_dsa))
}

/// The ML-DSA-65 seed of a peer key as the keyring holds it: the one parser
/// for it, for seeds loaded and seeds the wizard checks.
pub(crate) fn ml_dsa_seed(bytes: &[u8]) -> Result<Zeroizing<[u8; 32]>> {
    let seed: [u8; 32] = bytes.try_into().map_err(|_| {
        Error::InvalidPeerKey(format!(
            "ML-DSA-65 peer seed must be 32 bytes, got {}",
            bytes.len()
        ))
    })?;
    Ok(Zeroizing::new(seed))
}

/// The Ed25519 seed of a peer key as the keyring holds it: 64 bytes, the
/// 32-byte seed then the public key derived from it. A public half that does
/// not match the seed is refused, so a corrupt or mispasted key never names a
/// peer id other than the one its seed gives. The one parser for a peer key,
/// for keys loaded and keys a user adds.
pub(crate) fn peer_seed(key_bytes: &[u8]) -> Result<Zeroizing<[u8; 32]>> {
    if key_bytes.len() != 64 {
        return Err(Error::InvalidEd25519KeyLength(key_bytes.len()));
    }
    let key = crypto::Ed25519PrivateKey::from_bytes(key_bytes)
        .map_err(|error| Error::InvalidPeerKey(error.to_string()))?;
    Ok(Zeroizing::new(key.underlying().to_bytes()))
}

#[cfg(test)]
mod tests {
    use super::load_or_create_peer_seeds;
    use crypto::Key;
    use keyring::{Keyring, PEER_KEY, PEER_ML_DSA_KEY};

    #[test]
    fn peer_seeds_are_generated_once_and_reloaded() {
        let dir = tempfile::tempdir().unwrap();
        let keyring = keyring::FileKeyring::open(dir.path(), b"secret").unwrap();

        let first = load_or_create_peer_seeds(&keyring).unwrap();
        let second = load_or_create_peer_seeds(&keyring).unwrap();

        assert_eq!(first, second);
        assert_eq!(keyring.get(PEER_KEY).unwrap().len(), 64);
        assert_eq!(keyring.get(PEER_ML_DSA_KEY).unwrap().len(), 32);
        assert_ne!(first.ed25519().as_slice(), first.ml_dsa().as_slice());
    }

    #[test]
    fn an_ed25519_only_keyring_gets_one_stable_ml_dsa_seed() {
        let dir = tempfile::tempdir().unwrap();
        let keyring = keyring::FileKeyring::open(dir.path(), b"secret").unwrap();
        let ed25519 = crypto::generate_ed25519().unwrap();
        keyring.set(PEER_KEY, ed25519.raw()).unwrap();

        let first = load_or_create_peer_seeds(&keyring).unwrap();
        let second = load_or_create_peer_seeds(&keyring).unwrap();

        assert_eq!(first, second);
        assert_eq!(first.ed25519().as_slice(), &ed25519.raw()[..32]);
        assert_eq!(keyring.get(PEER_ML_DSA_KEY).unwrap().len(), 32);
    }
}
