//! Core Keyring trait

use zeroize::Zeroizing;

use crate::error::{Error, Result};

/// Keyring provides a simple set/get interface for a keyring service.
///
/// Keys are stored as raw bytes and can be used for cryptographic operations.
/// Different backends (file-based, OS keyring, systemd-creds) implement this trait.
pub trait Keyring: Send + Sync {
    /// Stores the given key in the keystore under the given name.
    ///
    /// If a key with the given name already exists it will be overridden.
    fn set(&self, name: &str, key: &[u8]) -> Result<()>;

    /// Stores the given key under the given name only if no key has that
    /// name, and returns `Error::AlreadyExists` otherwise, leaving the stored
    /// key as it was.
    ///
    /// Backends that can create a key without replacing one in a single step
    /// do so, so two writers racing to create a key never overwrite each
    /// other. This default looks the name up, then sets it: a backend with no
    /// such step (an OS keychain, a host callback) leaves the window between
    /// the two open to a concurrent writer; the OS keychain narrows it by
    /// reading the key back.
    fn create(&self, name: &str, key: &[u8]) -> Result<()> {
        match self.get(name) {
            Err(Error::NotFound(_)) => self.set(name, key),
            Ok(_) | Err(Error::Decryption(_)) => Err(Error::AlreadyExists(name.to_owned())),
            Err(error) => Err(error),
        }
    }

    /// Returns the key with the given name from the keystore.
    ///
    /// Returns `Error::NotFound` if no key with that name exists.
    /// The returned value is wrapped in `Zeroizing` to ensure key material is securely cleared on drop.
    fn get(&self, name: &str) -> Result<Zeroizing<Vec<u8>>>;

    /// Removes the key with the given name from the keystore.
    ///
    /// Returns `Error::NotFound` if no key with that name exists.
    fn delete(&self, name: &str) -> Result<()>;

    /// Removes the key stored under the given name if this keyring cannot
    /// read it (it was written with another secret), and returns whether it
    /// did. A key it can read stays, a replacement written since the caller
    /// last looked included.
    ///
    /// Backends that can take the stored key away in one step remove only
    /// the version they found unreadable, and never move a readable one
    /// from its name. This default reads the key, then deletes it: a backend
    /// with no such step leaves the window between the two open to a
    /// concurrent writer.
    fn delete_unreadable(&self, name: &str) -> Result<bool> {
        match self.get(name) {
            Err(Error::Decryption(_)) => match self.delete(name) {
                Ok(()) => Ok(true),
                Err(Error::NotFound(_)) => Ok(false),
                Err(error) => Err(error),
            },
            Ok(_) | Err(Error::NotFound(_)) => Ok(false),
            Err(error) => Err(error),
        }
    }

    /// Returns a list of all key names in the keyring.
    ///
    /// Returns `Error::SystemKeyringListNotSupported` if the backend does not
    /// support listing keys (e.g., OS system keyring).
    fn list(&self) -> Result<Vec<String>>;
}
