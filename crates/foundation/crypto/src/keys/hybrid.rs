//! Composite Ed25519 + ML-DSA-65 keys.
//!
//! A composite signature is simultaneous: both algorithms sign the same bytes,
//! and verification accepts only when both fixed-size halves verify. The
//! private key is the two 32-byte seeds concatenated; the public key and
//! signature concatenate the Ed25519 encoding followed by the ML-DSA-65 one.
//! Both halves sign a DefraDB domain-separated message so a plain Ed25519 or
//! ML-DSA-65 signature over the same payload cannot stand in for a half.

use subtle::ConstantTimeEq;
use zeroize::Zeroizing;

use crate::error::{crypto_error, signature_verification_failed};
use crate::keys::ed25519::{ed25519_key_from_seed, Ed25519PrivateKey, Ed25519PublicKey};
use crate::keys::ml_dsa::{MlDsa65PrivateKey, MlDsa65PublicKey};
use crate::keys::{Key, PrivateKey, PublicKey};
use crate::types::{
    KeyType, ED25519_ML_DSA_65_PRIVATE_KEY_SIZE, ED25519_ML_DSA_65_PUBLIC_KEY_SIZE,
    ED25519_ML_DSA_65_SIGNATURE_SIZE, ED25519_PUBLIC_KEY_SIZE, ML_DSA_65_PRIVATE_KEY_SIZE,
};
use crate::Result;

const ED25519_SIGNATURE_SIZE: usize = 64;
// One DefraDB-specific prefix, not the IETF composite-signature draft's
// encoding: no registered composite algorithm exists for this pair, so the
// format is Rust-only, and one prefix for both halves keeps a host-side
// remote signer to a single preimage.
const HYBRID_SIGNATURE_DOMAIN: &[u8] = b"DefraDB Ed25519+ML-DSA-65 composite signature v1\0";

fn hybrid_signing_input(data: &[u8]) -> Vec<u8> {
    let mut input = Vec::with_capacity(HYBRID_SIGNATURE_DOMAIN.len() + data.len());
    input.extend_from_slice(HYBRID_SIGNATURE_DOMAIN);
    input.extend_from_slice(data);
    input
}

/// A composite Ed25519 + ML-DSA-65 signing key serialized as both seeds.
pub struct Ed25519MlDsa65PrivateKey {
    ed25519: Ed25519PrivateKey,
    ml_dsa: MlDsa65PrivateKey,
    raw: Zeroizing<[u8; ED25519_ML_DSA_65_PRIVATE_KEY_SIZE]>,
    public: Ed25519MlDsa65PublicKey,
}

impl Ed25519MlDsa65PrivateKey {
    /// Expand the Ed25519 seed followed by the ML-DSA-65 seed.
    pub fn from_bytes(bytes: &[u8]) -> Result<Self> {
        if bytes.len() != ED25519_ML_DSA_65_PRIVATE_KEY_SIZE {
            return Err(crypto_error(format!(
                "Ed25519 + ML-DSA-65 private key must be {ED25519_ML_DSA_65_PRIVATE_KEY_SIZE} bytes, got {} bytes",
                bytes.len()
            )));
        }
        let mut raw = Zeroizing::new([0u8; ED25519_ML_DSA_65_PRIVATE_KEY_SIZE]);
        raw.copy_from_slice(bytes);
        let ed_full = Zeroizing::new(ed25519_key_from_seed(&raw[..ED25519_PUBLIC_KEY_SIZE])?);
        let ed25519 = Ed25519PrivateKey::from_bytes(&ed_full)?;
        let ml_dsa = MlDsa65PrivateKey::from_bytes(
            &raw[ED25519_PUBLIC_KEY_SIZE..ED25519_PUBLIC_KEY_SIZE + ML_DSA_65_PRIVATE_KEY_SIZE],
        )?;
        let public =
            Ed25519MlDsa65PublicKey::from_parts(ed25519.to_public_key(), ml_dsa.to_public_key());
        Ok(Self {
            ed25519,
            ml_dsa,
            raw,
            public,
        })
    }

    /// The matching composite public key.
    pub fn to_public_key(&self) -> Ed25519MlDsa65PublicKey {
        self.public.clone()
    }
}

impl Key for Ed25519MlDsa65PrivateKey {
    fn equal(&self, other: &dyn Key) -> bool {
        other.key_type() == self.key_type() && self.raw().ct_eq(other.raw()).into()
    }

    fn raw(&self) -> &[u8] {
        self.raw.as_slice()
    }

    fn key_type(&self) -> KeyType {
        KeyType::Ed25519MlDsa65
    }
}

impl PrivateKey for Ed25519MlDsa65PrivateKey {
    fn sign(&self, data: &[u8]) -> Result<Vec<u8>> {
        let input = hybrid_signing_input(data);
        let ed25519 = self.ed25519.sign(&input)?;
        let ml_dsa = self.ml_dsa.sign(&input)?;
        let mut signature = Vec::with_capacity(ED25519_ML_DSA_65_SIGNATURE_SIZE);
        signature.extend_from_slice(&ed25519);
        signature.extend_from_slice(&ml_dsa);
        Ok(signature)
    }

    fn public_key(&self) -> &dyn PublicKey {
        &self.public
    }
}

/// A composite Ed25519 + ML-DSA-65 public key.
#[derive(Clone)]
pub struct Ed25519MlDsa65PublicKey {
    ed25519: Ed25519PublicKey,
    ml_dsa: MlDsa65PublicKey,
    raw: Vec<u8>,
}

impl Ed25519MlDsa65PublicKey {
    /// Decode the Ed25519 public key followed by the ML-DSA-65 public key.
    pub fn from_bytes(bytes: &[u8]) -> Result<Self> {
        if bytes.len() != ED25519_ML_DSA_65_PUBLIC_KEY_SIZE {
            return Err(crypto_error(format!(
                "Ed25519 + ML-DSA-65 public key must be {ED25519_ML_DSA_65_PUBLIC_KEY_SIZE} bytes, got {} bytes",
                bytes.len()
            )));
        }
        let ed25519 = Ed25519PublicKey::from_bytes(&bytes[..ED25519_PUBLIC_KEY_SIZE])?;
        let ml_dsa = MlDsa65PublicKey::from_bytes(&bytes[ED25519_PUBLIC_KEY_SIZE..])?;
        Ok(Self {
            ed25519,
            ml_dsa,
            raw: bytes.to_vec(),
        })
    }

    fn from_parts(ed25519: Ed25519PublicKey, ml_dsa: MlDsa65PublicKey) -> Self {
        let mut raw = Vec::with_capacity(ED25519_ML_DSA_65_PUBLIC_KEY_SIZE);
        raw.extend_from_slice(ed25519.raw());
        raw.extend_from_slice(ml_dsa.raw());
        Self {
            ed25519,
            ml_dsa,
            raw,
        }
    }
}

impl Key for Ed25519MlDsa65PublicKey {
    fn equal(&self, other: &dyn Key) -> bool {
        other.key_type() == self.key_type() && self.raw() == other.raw()
    }

    fn raw(&self) -> &[u8] {
        &self.raw
    }

    fn key_type(&self) -> KeyType {
        KeyType::Ed25519MlDsa65
    }
}

impl PublicKey for Ed25519MlDsa65PublicKey {
    fn verify(&self, data: &[u8], signature: &[u8]) -> Result<bool> {
        if signature.len() != ED25519_ML_DSA_65_SIGNATURE_SIZE {
            return Err(signature_verification_failed());
        }
        let input = hybrid_signing_input(data);
        let (ed25519, ml_dsa) = signature.split_at(ED25519_SIGNATURE_SIZE);
        let ed25519_ok = self.ed25519.verify(&input, ed25519)?;
        let ml_dsa_ok = self.ml_dsa.verify(&input, ml_dsa)?;
        if !(ed25519_ok && ml_dsa_ok) {
            return Err(signature_verification_failed());
        }
        Ok(true)
    }

    fn did(&self) -> Result<String> {
        crate::did::create_did_key(self.key_type(), self.raw())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::{ED25519_ML_DSA_65_PUBLIC_KEY_SIZE, ML_DSA_65_SIGNATURE_SIZE};

    fn key() -> Ed25519MlDsa65PrivateKey {
        let mut seeds = [0u8; ED25519_ML_DSA_65_PRIVATE_KEY_SIZE];
        seeds[..32].fill(7);
        seeds[32..].fill(9);
        Ed25519MlDsa65PrivateKey::from_bytes(&seeds).unwrap()
    }

    #[test]
    fn deterministic_signature_verifies_with_both_halves() {
        let key = key();
        let public = key.public_key();
        let message = b"a signed document block";

        let first = key.sign(message).unwrap();
        let second = key.sign(message).unwrap();

        assert_eq!(first, second);
        assert_eq!(public.raw().len(), ED25519_ML_DSA_65_PUBLIC_KEY_SIZE);
        assert_eq!(first.len(), ED25519_ML_DSA_65_SIGNATURE_SIZE);
        assert!(public.verify(message, &first).unwrap());
    }

    #[test]
    fn invalid_ed25519_half_is_refused() {
        let key = key();
        let message = b"a signed document block";
        let mut signature = key.sign(message).unwrap();
        signature[0] ^= 0xff;

        assert!(key.public_key().verify(message, &signature).is_err());
    }

    #[test]
    fn invalid_ml_dsa_65_half_is_refused() {
        let key = key();
        let message = b"a signed document block";
        let mut signature = key.sign(message).unwrap();
        signature[ED25519_SIGNATURE_SIZE] ^= 0xff;

        assert!(key.public_key().verify(message, &signature).is_err());
    }

    #[test]
    fn wrong_signature_length_is_refused() {
        let key = key();
        let message = b"a signed document block";
        let mut signature = key.sign(message).unwrap();
        signature.pop();

        assert!(key.public_key().verify(message, &signature).is_err());
    }

    #[test]
    fn halves_do_not_stand_in_for_plain_signatures() {
        let key = key();
        let message = b"a signed document block";
        let signature = key.sign(message).unwrap();
        let public = key.to_public_key();

        assert!(public
            .ed25519
            .verify(message, &signature[..ED25519_SIGNATURE_SIZE])
            .is_err());
        assert!(public
            .ml_dsa
            .verify(message, &signature[ED25519_SIGNATURE_SIZE..])
            .is_err());
        assert_eq!(
            signature[ED25519_SIGNATURE_SIZE..].len(),
            ML_DSA_65_SIGNATURE_SIZE
        );
    }
}
