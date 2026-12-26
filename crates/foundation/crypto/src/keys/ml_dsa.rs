//! FIPS 204 ML-DSA-65 keys.

use ml_dsa::signature::{Keypair, Signer, Verifier};
use ml_dsa::{EncodedVerifyingKey, MlDsa65, Seed, Signature, SigningKey, VerifyingKey};
use subtle::ConstantTimeEq;
use zeroize::Zeroizing;

use crate::error::{crypto_error, signature_verification_failed};
use crate::keys::{Key, PrivateKey, PublicKey};
use crate::{KeyType, Result};

/// A signing key serialized as its 32-byte seed.
pub struct MlDsa65PrivateKey {
    key: SigningKey<MlDsa65>,
    public: MlDsa65PublicKey,
}

impl MlDsa65PrivateKey {
    /// Expand a 32-byte ML-DSA signing seed.
    pub fn from_bytes(bytes: &[u8]) -> Result<Self> {
        let seed = Zeroizing::new(
            Seed::try_from(bytes).map_err(|_| crypto_error("ML-DSA-65 seed must be 32 bytes"))?,
        );
        let key = SigningKey::from_seed(&seed);
        let verifying_key = key.verifying_key();
        let public = MlDsa65PublicKey {
            bytes: verifying_key.encode(),
            key: verifying_key,
        };
        Ok(Self { key, public })
    }

    /// The matching ML-DSA-65 public key.
    pub fn to_public_key(&self) -> MlDsa65PublicKey {
        self.public.clone()
    }
}

impl Key for MlDsa65PrivateKey {
    fn equal(&self, other: &dyn Key) -> bool {
        other.key_type() == self.key_type() && self.raw().ct_eq(other.raw()).into()
    }

    fn raw(&self) -> &[u8] {
        self.key.as_seed().as_slice()
    }

    fn key_type(&self) -> KeyType {
        KeyType::MlDsa65
    }
}

impl PrivateKey for MlDsa65PrivateKey {
    fn sign(&self, data: &[u8]) -> Result<Vec<u8>> {
        // Signed genesis CIDs require the same signature when a create is recomputed.
        let signature = self
            .key
            .try_sign(data)
            .map_err(|_| crypto_error("ML-DSA-65 signing failed"))?;
        verified_signature_bytes(&self.public, data, &signature)
    }

    fn public_key(&self) -> &dyn PublicKey {
        &self.public
    }
}

fn verified_signature_bytes(
    public: &MlDsa65PublicKey,
    data: &[u8],
    signature: &Signature<MlDsa65>,
) -> Result<Vec<u8>> {
    public
        .key
        .verify(data, signature)
        .map_err(|_| signature_verification_failed())?;
    Ok(signature.encode().to_vec())
}

/// A verifying key serialized as the 1952-byte FIPS 204 public key.
#[derive(Clone)]
pub struct MlDsa65PublicKey {
    key: VerifyingKey<MlDsa65>,
    bytes: EncodedVerifyingKey<MlDsa65>,
}

impl MlDsa65PublicKey {
    /// Decode a FIPS 204 public key.
    pub fn from_bytes(bytes: &[u8]) -> Result<Self> {
        let bytes = EncodedVerifyingKey::<MlDsa65>::try_from(bytes)
            .map_err(|_| crypto_error("ML-DSA-65 public key must be 1952 bytes"))?;
        let key = VerifyingKey::decode(&bytes);
        Ok(Self { key, bytes })
    }
}

impl Key for MlDsa65PublicKey {
    fn equal(&self, other: &dyn Key) -> bool {
        other.key_type() == self.key_type() && self.raw() == other.raw()
    }

    fn raw(&self) -> &[u8] {
        self.bytes.as_slice()
    }

    fn key_type(&self) -> KeyType {
        KeyType::MlDsa65
    }
}

impl PublicKey for MlDsa65PublicKey {
    fn verify(&self, data: &[u8], signature: &[u8]) -> Result<bool> {
        let signature =
            Signature::try_from(signature).map_err(|_| signature_verification_failed())?;
        self.key
            .verify(data, &signature)
            .map(|()| true)
            .map_err(|_| signature_verification_failed())
    }

    fn did(&self) -> Result<String> {
        crate::did::create_did_key(self.key_type(), self.raw())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_generated_signature_that_fails_verification_is_refused() {
        let mut signer = MlDsa65PrivateKey::from_bytes(&[7; 32]).unwrap();
        signer.public = MlDsa65PrivateKey::from_bytes(&[8; 32]).unwrap().public;

        let error = signer.sign(b"block").unwrap_err();
        assert!(matches!(
            error,
            crate::Error::Crypto(message) if message == "signature verification failed"
        ));
    }

    #[test]
    fn deterministic_ml_dsa_signatures_verify_against_the_signer() {
        let signer = MlDsa65PrivateKey::from_bytes(&[9; 32]).unwrap();
        let first = signer.sign(b"block").unwrap();
        let second = signer.sign(b"block").unwrap();

        assert_eq!(first, second);
        assert!(signer.public.verify(b"block", &first).unwrap());
    }
}
