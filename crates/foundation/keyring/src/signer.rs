//! Key handle backed by a keyring.
//!
//! Supports on-demand private key access for byte stores and public key access
//! and signing for devices.
//! The key is fetched from the keyring on each request rather than
//! being cached, minimizing the risk of key material being leaked via
//! memory paging.

use std::sync::Arc;

use zeroize::Zeroizing;

use crate::error::{Error, Result};
use crate::key_name::KeyName;
use crate::Keyring;

/// A handle to a key stored in a keyring.
///
/// `KeyHandle` provides on-demand access to cryptographic keys without caching
/// the key material in memory. This minimizes the risk of key material being
/// leaked through memory paging or other side channels.
///
/// The handle stores a reference to the keyring and the key name.
/// Signing devices use the handle to sign without releasing private material.
///
/// # Example
///
/// ```ignore
/// use keyring::{FileKeyring, KeyHandle, KeyType, KeyName};
/// use std::sync::Arc;
///
/// let keyring = Arc::new(FileKeyring::open("./keys", b"password")?);
/// keyring.set("my-key", &[0u8; 64])?;
///
/// // Create a verified handle (validates key exists and has correct length)
/// let handle = KeyHandle::new_verified(keyring, "my-key", KeyType::Ed25519)?;
///
/// // Get key bytes on demand
/// let key_bytes = handle.get_key_bytes()?;
/// ```
pub struct KeyHandle {
    keyring: Arc<dyn Keyring>,
    key_name: KeyName,
    key_type: KeyType,
}

/// Key type for determining how to interpret key bytes
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum KeyType {
    /// secp256k1 ECDSA key (32 bytes scalar)
    Secp256k1,
    /// P-256 ECDSA key (32 bytes scalar).
    Secp256r1,
    /// Ed25519 key (64 bytes: 32-byte seed + 32-byte public key)
    ///
    /// This matches Go's ed25519.PrivateKey type which stores the full keypair.
    Ed25519,
}

impl KeyType {
    /// Get the expected key length in bytes for this key type.
    pub fn expected_length(&self) -> usize {
        match self {
            KeyType::Secp256k1 | KeyType::Secp256r1 => 32,
            KeyType::Ed25519 => 64,
        }
    }
}

impl KeyHandle {
    /// Create a new key handle without verification.
    ///
    /// The key may not exist or may have incorrect length. Call `verify_key`
    /// to validate, or use `new_verified` for immediate validation.
    pub fn new(
        keyring: Arc<dyn Keyring>,
        key_name: impl Into<String>,
        key_type: KeyType,
    ) -> Result<Self> {
        let key_name = KeyName::new(key_name)?;
        Ok(Self {
            keyring,
            key_name,
            key_type,
        })
    }

    /// Create a new key handle with immediate verification.
    ///
    /// This constructor validates that the key exists in the keyring and
    /// has the expected length for the specified key type. Returns an error
    /// if the key is missing or has incorrect length.
    ///
    /// This is the recommended constructor when you need to ensure the key
    /// is valid before proceeding.
    pub fn new_verified(
        keyring: Arc<dyn Keyring>,
        key_name: impl Into<String>,
        key_type: KeyType,
    ) -> Result<Self> {
        let handle = Self::new(keyring, key_name, key_type)?;
        handle.verify_key()?;
        Ok(handle)
    }

    /// Verify that the key exists in the keyring and has the correct length.
    ///
    /// Returns an error if the key doesn't exist or has incorrect length
    /// for the specified key type.
    pub fn verify_key(&self) -> Result<()> {
        let (key_bytes, expected_lengths): (Zeroizing<Vec<u8>>, &'static [usize]) =
            match self.keyring.get_private_key(self.key_name.as_str()) {
                Ok(key_bytes) => (key_bytes, private_key_lengths(self.key_type)),
                Err(Error::YubiKeyPrivateOperation) if self.key_type == KeyType::Secp256r1 => {
                    let key_bytes = self.keyring.public_key(self.key_name.as_str())?;
                    (key_bytes, &[33, 65])
                }
                Err(error) => return Err(error),
            };
        if !expected_lengths.contains(&key_bytes.len()) {
            return Err(Error::Decryption(format!(
                "invalid key length for {:?}: expected one of {:?} bytes, got {}",
                self.key_type,
                expected_lengths,
                key_bytes.len()
            )));
        }
        Ok(())
    }

    /// Get the key name.
    pub fn key_name(&self) -> &KeyName {
        &self.key_name
    }

    /// Get the key type.
    pub fn key_type(&self) -> KeyType {
        self.key_type
    }

    /// Read the public key of a signing device.
    pub fn public_key_bytes(&self) -> Result<Zeroizing<Vec<u8>>> {
        self.keyring.public_key(self.key_name.as_str())
    }

    /// Ask the device to sign the message.
    pub fn sign(&self, message: &[u8]) -> Result<Vec<u8>> {
        self.keyring.sign(self.key_name.as_str(), message)
    }

    /// Get the raw key bytes from the keyring.
    ///
    /// Returns an error if the key doesn't exist or can't be decrypted.
    /// The key is fetched fresh from the keyring on each call, wrapped in Zeroizing
    /// to ensure the key material is securely cleared on drop.
    pub fn get_key_bytes(&self) -> Result<Zeroizing<Vec<u8>>> {
        self.keyring.get_private_key(self.key_name.as_str())
    }
}

fn private_key_lengths(key_type: KeyType) -> &'static [usize] {
    const SECP256K1: &[usize] = &[32];
    const SECP256R1: &[usize] = &[32];
    const ED25519: &[usize] = &[64];

    match key_type {
        KeyType::Secp256k1 => SECP256K1,
        KeyType::Secp256r1 => SECP256R1,
        KeyType::Ed25519 => ED25519,
    }
}

/// Type alias for backward compatibility
#[deprecated(since = "0.2.0", note = "Renamed to KeyHandle")]
pub type KeyringSigner = KeyHandle;
