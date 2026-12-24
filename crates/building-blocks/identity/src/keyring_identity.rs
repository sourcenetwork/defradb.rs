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
            return Err(Error::Crypto(crypto::error::crypto_error(
                "keyring signer must use P-256",
            )));
        }
        let public_key = handle.public_key_bytes().map_err(Error::KeyringPublicKey)?;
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
    fn sign_message(&self, data: &[u8]) -> Result<Vec<u8>> {
        let signature = self.handle.sign(data).map_err(Error::KeyringSigning)?;
        // A card or slot can change after the public key is loaded.
        if !matches!(self.public_key.verify(data, &signature), Ok(true)) {
            return Err(Error::KeyringSignatureMismatch);
        }
        Ok(signature)
    }
}
