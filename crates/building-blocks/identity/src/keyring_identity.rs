use crypto::keys::{secp256r1::Secp256r1PublicKey, PublicKey};
use keyring::KeyHandle;

use crate::{Did, Error, Identity, Result, SigningIdentity};

/// A P-256 identity whose signing operation stays with its keyring.
pub struct KeyringIdentity {
    handle: KeyHandle,
    public_key: Secp256r1PublicKey,
}

impl KeyringIdentity {
    pub fn new(handle: KeyHandle) -> Result<Self> {
        if handle.key_type() != keyring::KeyType::Secp256r1 {
            return Err(Error::PublicKeyDerivation(
                "keyring signer must use P-256".into(),
            ));
        }
        let public_key = handle
            .public_key_bytes()
            .map_err(|error| Error::PublicKeyDerivation(error.to_string()))?;
        Ok(Self {
            handle,
            public_key: Secp256r1PublicKey::from_bytes(&public_key)?,
        })
    }
}

impl Identity for KeyringIdentity {
    fn pub_key(&self) -> &dyn PublicKey {
        &self.public_key
    }

    fn did(&self) -> Result<Did> {
        Did::new(self.public_key.did()?)
    }
}

impl SigningIdentity for KeyringIdentity {
    fn sign_message(&self, data: &[u8]) -> defra_core::Result<Vec<u8>> {
        let signature = self
            .handle
            .sign(data)
            .map_err(|error| defra_core::Error::Crypto(error.to_string()))?;
        // A card or slot can change after the public key is loaded.
        if !matches!(self.public_key.verify(data, &signature), Ok(true)) {
            return Err(defra_core::Error::Crypto(
                "keyring signature does not match the identity public key".into(),
            ));
        }
        Ok(signature)
    }
}
