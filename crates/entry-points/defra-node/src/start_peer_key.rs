//! A peer key the caller supplies for one start, as Go's `P2PPrivateKey`.

use std::fmt;

use zeroize::Zeroizing;

use crate::{Error, Result};

/// A peer key for one start: used as given, never checked against the key
/// the store holds and never recorded in it, so a later start without it
/// carries on with the store's own key.
///
/// Modeled by `proofs/tla/PeerKeyLoad.tla` and `proofs/lean/PeerKeyLoad.lean`.
#[derive(Clone, PartialEq, Eq)]
pub struct StartPeerKey {
    ed25519: Zeroizing<[u8; 32]>,
    ml_dsa: Option<Zeroizing<[u8; 32]>>,
}

impl StartPeerKey {
    /// A private key in either the legacy Ed25519 form (32-byte seed or
    /// 64-byte seed and public key) or the 96-byte hybrid form (the 64-byte
    /// Ed25519 key followed by the 32-byte ML-DSA-65 seed).
    pub fn from_private_key(bytes: &[u8]) -> Result<Self> {
        match bytes.len() {
            96 => {
                let ed25519 = Self::from_ed25519_private_key(&bytes[..64])?;
                let ml_dsa =
                    Zeroizing::new(bytes[64..].try_into().map_err(|_| {
                        Error::InvalidStartPeerKey("invalid ML-DSA-65 seed".into())
                    })?);
                Ok(Self {
                    ed25519: ed25519.ed25519,
                    ml_dsa: Some(ml_dsa),
                })
            }
            _ => Self::from_ed25519_private_key(bytes),
        }
    }

    /// The start key an Ed25519 private key's bytes name: its 32-byte seed,
    /// or the 64-byte seed and public key.
    pub fn from_ed25519_private_key(bytes: &[u8]) -> Result<Self> {
        use crypto::Key;
        let key = crypto::Ed25519PrivateKey::from_bytes(bytes)
            .map_err(|error| Error::InvalidStartPeerKey(error.to_string()))?;
        let raw = key.raw();
        let seed: [u8; 32] = raw
            .get(..32)
            .and_then(|seed| seed.try_into().ok())
            .ok_or_else(|| Error::InvalidStartPeerKey(format!("{} bytes", raw.len())))?;
        Ok(Self {
            ed25519: Zeroizing::new(seed),
            ml_dsa: None,
        })
    }

    /// A start key with both halves of a hybrid pinc identity.
    pub fn from_seed_pair(ed25519: [u8; 32], ml_dsa: [u8; 32]) -> Self {
        Self {
            ed25519: Zeroizing::new(ed25519),
            ml_dsa: Some(Zeroizing::new(ml_dsa)),
        }
    }

    /// Both pinc seed halves. A start key made from only an Ed25519 private
    /// key gets a fresh independent ML-DSA-65 seed for this start.
    #[cfg(feature = "p2p")]
    pub(crate) fn seeds(&self) -> Result<defra_pinc::PeerSeeds> {
        let ml_dsa = match &self.ml_dsa {
            Some(seed) => seed.clone(),
            None => defra_pinc::generate_ml_dsa_seed()?,
        };
        Ok(defra_pinc::PeerSeeds::new(self.ed25519.clone(), ml_dsa))
    }
}

impl fmt::Debug for StartPeerKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("StartPeerKey(<redacted>)")
    }
}
