//! The node's peer key.

use tracing::info;
use zeroize::Zeroizing;

use super::node::Node;
use crate::config::Config;
use crate::error::{Error, Result};

impl Node {
    /// Load the peer key's Ed25519 seed from the keyring, or generate a key
    /// and store it there first.
    ///
    /// The keyring holds 64 bytes, the 32-byte seed then the 32-byte public
    /// key; the seed is what the hybrid pinc identity is derived from.
    pub(super) fn init_peer_key(config: &Config) -> Result<Zeroizing<[u8; 32]>> {
        use keyring::PEER_KEY;

        let kr = crate::commands::open_keyring(config)?;

        match kr.get(PEER_KEY) {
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
        }
    }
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
