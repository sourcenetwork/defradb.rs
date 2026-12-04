//! Core Keyring trait

use zeroize::Zeroizing;

use crate::error::Result;

/// Keyring provides a simple set/get interface for a keyring service.
///
/// Byte stores expose private material. Signing devices expose public keys and sign in place.
/// Different backends (file-based, OS keyring, systemd-creds) implement this trait.
pub trait Keyring: Send + Sync {
    /// Stores the given key in the keystore under the given name.
    ///
    /// Byte stores replace existing keys. A YubiKey requires an empty byte
    /// slice to generate a new key and refuses an occupied slot.
    fn set(&self, name: &str, key: &[u8]) -> Result<()>;

    /// Returns the key with the given name from the keystore.
    ///
    /// Returns `Error::NotFound` if no key with that name exists.
    /// For a YubiKey, returns the slot's public key. Use `get_private_key` to
    /// explicitly request private material from an exporting backend.
    /// The returned value is wrapped in `Zeroizing` to ensure key material is securely cleared on drop.
    fn get(&self, name: &str) -> Result<Zeroizing<Vec<u8>>>;

    /// Returns private material only when the backend supports export.
    fn get_private_key(&self, name: &str) -> Result<Zeroizing<Vec<u8>>> {
        self.get(name)
    }

    /// Returns the public key of an on-device signer.
    fn public_key(&self, _name: &str) -> Result<Zeroizing<Vec<u8>>> {
        Err(crate::Error::SigningUnsupported)
    }

    /// Signs a message in place with a non-exportable key.
    fn sign(&self, _name: &str, _message: &[u8]) -> Result<Vec<u8>> {
        Err(crate::Error::SigningUnsupported)
    }

    /// Removes the key with the given name from the keystore.
    ///
    /// Returns `Error::NotFound` if no key with that name exists.
    fn delete(&self, name: &str) -> Result<()>;

    /// Returns a list of all key names in the keyring.
    ///
    /// Returns `Error::SystemKeyringListNotSupported` if the backend does not
    /// support listing keys (e.g., OS system keyring).
    fn list(&self) -> Result<Vec<String>>;
}
