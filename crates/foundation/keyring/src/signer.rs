//! Key handle backed by keyring
//!
//! Provides access to keys stored in a keyring with on-demand fetching.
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
/// The handle stores a reference to the keyring and the key name, fetching
/// the actual key bytes only when needed.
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

/// Marker for an ML-DSA-65 seed stored with its key type.
pub const ML_DSA_SEED_PREFIX: &str = "mldsa65:";

/// Marker for an Ed25519 + ML-DSA-65 key's two seeds stored with its key type.
pub const ED25519_ML_DSA_65_SEED_PREFIX: &str = "ed25519-mldsa65:";

/// Key type for determining how to interpret key bytes
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum KeyType {
    /// secp256k1 ECDSA key (32 bytes scalar)
    Secp256k1,
    /// Ed25519 key (64 bytes: 32-byte seed + 32-byte public key)
    ///
    /// This matches Go's ed25519.PrivateKey type which stores the full keypair.
    Ed25519,
    /// ML-DSA-65 signing seed.
    MlDsa65,
    /// Composite Ed25519 + ML-DSA-65 key (two 32-byte seeds).
    Ed25519MlDsa65,
}

impl KeyType {
    /// Get the expected key length in bytes for this key type.
    pub fn expected_length(&self) -> usize {
        match self {
            KeyType::Secp256k1 => 32,
            KeyType::Ed25519 => 64,
            // Length alone does not tell these apart from Secp256k1 and
            // Ed25519 keys of the same size: the stored key type does.
            KeyType::MlDsa65 => 32,
            KeyType::Ed25519MlDsa65 => 64,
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
        let key_bytes = self.get_key_bytes()?;
        let expected_len = self.key_type.expected_length();
        if key_bytes.len() != expected_len {
            return Err(Error::Decryption(format!(
                "invalid key length for {:?}: expected {} bytes, got {}",
                self.key_type,
                expected_len,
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

    /// Get the raw key bytes from the keyring, removing a stored key-type marker.
    ///
    /// Returns an error if the key doesn't exist or can't be decrypted.
    /// The key is fetched fresh from the keyring on each call, wrapped in Zeroizing
    /// to ensure the key material is securely cleared on drop.
    pub fn get_key_bytes(&self) -> Result<Zeroizing<Vec<u8>>> {
        let key_bytes = self.keyring.get(self.key_name.as_str())?;
        // A raw key can itself begin with the marker bytes.
        let marker = match self.key_type {
            KeyType::MlDsa65 => Some(ML_DSA_SEED_PREFIX.as_bytes()),
            KeyType::Ed25519MlDsa65 => Some(ED25519_ML_DSA_65_SEED_PREFIX.as_bytes()),
            _ => None,
        };
        if let Some(marker) = marker {
            if key_bytes.len() != self.key_type.expected_length() {
                if let Some(key) = key_bytes.strip_prefix(marker) {
                    return Ok(Zeroizing::new(key.to_vec()));
                }
            }
        }
        Ok(key_bytes)
    }
}

/// Type alias for backward compatibility
#[deprecated(since = "0.2.0", note = "Renamed to KeyHandle")]
pub type KeyringSigner = KeyHandle;
