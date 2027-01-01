//! Key generation functions
//!
//! This module provides functions for generating cryptographic key pairs
//! for various key types (secp256k1, Ed25519, X25519).

use ed25519_dalek::SigningKey as Ed25519SigningKey;
use k256::ecdsa::SigningKey as Secp256k1SigningKey;
use p256::ecdsa::SigningKey as Secp256r1SigningKey;
use rand::rand_core::UnwrapErr;
use rand::rngs::SysRng;
use rand::TryRng;
use x25519_dalek::StaticSecret;
use zeroize::Zeroizing;

use crate::Result;

use crate::error::{crypto_error, unsupported_key_type};
#[cfg(not(target_arch = "wasm32"))]
use crate::keys::bls::BlsPublicKey;
use crate::keys::{
    ed25519::{Ed25519PrivateKey, Ed25519PublicKey},
    hybrid::{Ed25519MlDsa65PrivateKey, Ed25519MlDsa65PublicKey},
    ml_dsa::{MlDsa65PrivateKey, MlDsa65PublicKey},
    secp256k1::{Secp256k1PrivateKey, Secp256k1PublicKey},
    secp256r1::{Secp256r1PrivateKey, Secp256r1PublicKey},
    PrivateKey,
};
use crate::types::{KeyType, AES_KEY_SIZE, ED25519_ML_DSA_65_PRIVATE_KEY_SIZE};

/// Generate a new private key of the specified type
///
/// # Parameters
/// * `key_type` - The type of key to generate
///
/// # Returns
/// A boxed private key implementing the PrivateKey trait
///
/// # Example
/// ```ignore
/// let private_key = generate_key(KeyType::Ed25519)?;
/// let signature = private_key.sign(b"message")?;
/// ```
pub fn generate_key(key_type: KeyType) -> Result<Box<dyn PrivateKey>> {
    match key_type {
        KeyType::MlDsa65 => {
            let mut seed = Zeroizing::new([0u8; 32]);
            SysRng
                .try_fill_bytes(seed.as_mut())
                .map_err(|error| crypto_error(format!("key generation failed: {error}")))?;
            Ok(Box::new(MlDsa65PrivateKey::from_bytes(seed.as_ref())?))
        }
        KeyType::Ed25519MlDsa65 => {
            let mut seeds = Zeroizing::new([0u8; ED25519_ML_DSA_65_PRIVATE_KEY_SIZE]);
            SysRng
                .try_fill_bytes(seeds.as_mut())
                .map_err(|error| crypto_error(format!("key generation failed: {error}")))?;
            Ok(Box::new(Ed25519MlDsa65PrivateKey::from_bytes(
                seeds.as_ref(),
            )?))
        }
        KeyType::Secp256k1 => {
            let key = generate_secp256k1()?;
            Ok(Box::new(key))
        }
        KeyType::Ed25519 => {
            let key = generate_ed25519()?;
            Ok(Box::new(key))
        }
        KeyType::Secp256r1 => {
            let key = generate_secp256r1()?;
            Ok(Box::new(key))
        }
        KeyType::Bls12381 => Err(unsupported_key_type(key_type)),
    }
}

/// Generate a new secp256k1 private key
///
/// # Returns
/// A new secp256k1 private key
///
/// # Example
/// ```ignore
/// let private_key = generate_secp256k1()?;
/// let public_key = private_key.public_key();
/// ```
pub fn generate_secp256k1() -> Result<Secp256k1PrivateKey> {
    loop {
        let mut bytes = Zeroizing::new([0u8; 32]);
        SysRng
            .try_fill_bytes(bytes.as_mut())
            .map_err(|error| crypto_error(format!("key generation failed: {error}")))?;
        if Secp256k1SigningKey::from_slice(bytes.as_ref()).is_ok() {
            return Secp256k1PrivateKey::from_bytes(bytes.as_ref());
        }
    }
}

/// Generate a new secp256r1 (P-256) private key
pub fn generate_secp256r1() -> Result<Secp256r1PrivateKey> {
    loop {
        let mut bytes = Zeroizing::new([0u8; 32]);
        SysRng
            .try_fill_bytes(bytes.as_mut())
            .map_err(|error| crypto_error(format!("key generation failed: {error}")))?;
        if Secp256r1SigningKey::from_slice(bytes.as_ref()).is_ok() {
            return Secp256r1PrivateKey::from_bytes(bytes.as_ref());
        }
    }
}

/// Generate a new Ed25519 private key
///
/// # Returns
/// A new Ed25519 private key
///
/// # Example
/// ```ignore
/// let private_key = generate_ed25519()?;
/// let signature = private_key.sign(b"message")?;
/// ```
pub fn generate_ed25519() -> Result<Ed25519PrivateKey> {
    use zeroize::Zeroize;

    let mut seed = [0u8; 32];
    SysRng
        .try_fill_bytes(&mut seed)
        .map_err(|e| crypto_error(format!("RNG failure in Ed25519 key generation: {}", e)))?;

    let signing_key = Ed25519SigningKey::from_bytes(&seed);

    let public = signing_key.verifying_key().to_bytes();
    let mut key_bytes = Vec::with_capacity(64);
    key_bytes.extend_from_slice(&seed);
    key_bytes.extend_from_slice(&public);

    seed.zeroize();
    let result = Ed25519PrivateKey::from_bytes(&key_bytes);
    key_bytes.zeroize();
    result
}

/// Generate a new X25519 private key for ECIES
///
/// # Returns
/// A new X25519 static secret
///
/// # Example
/// ```ignore
/// let private_key = generate_x25519()?;
/// let public_key = x25519_dalek::PublicKey::from(&private_key);
/// ```
pub fn generate_x25519() -> Result<StaticSecret> {
    Ok(StaticSecret::random_from_rng(&mut UnwrapErr(SysRng)))
}

/// Generate a new AES-256 key
///
/// # Returns
/// A 32-byte AES-256 key
///
/// # Example
/// ```ignore
/// let aes_key = generate_aes256()?;
/// let (ciphertext, nonce) = encrypt_aes(plaintext, &aes_key, &[], true)?;
/// ```
pub fn generate_aes256() -> Result<Vec<u8>> {
    let mut key = vec![0u8; AES_KEY_SIZE];
    SysRng
        .try_fill_bytes(&mut key)
        .map_err(|e| crypto_error(format!("RNG failure in AES-256 key generation: {}", e)))?;
    Ok(key)
}

/// Parse a private key from bytes
///
/// # Parameters
/// * `key_type` - The type of key
/// * `bytes` - The raw key bytes
///
/// # Returns
/// A boxed private key implementing the PrivateKey trait
pub fn private_key_from_bytes(key_type: KeyType, bytes: &[u8]) -> Result<Box<dyn PrivateKey>> {
    // Validate against obviously weak keys
    if !bytes.is_empty() {
        if bytes.iter().all(|&b| b == 0) {
            return Err(crypto_error(
                "private key is all zeros (cryptographically weak)",
            ));
        }
        if bytes.iter().all(|&b| b == 0xFF) {
            return Err(crypto_error(
                "private key is all ones (cryptographically weak)",
            ));
        }
    }

    match key_type {
        KeyType::Secp256k1 => {
            let key = Secp256k1PrivateKey::from_bytes(bytes)?;
            Ok(Box::new(key))
        }
        KeyType::MlDsa65 => Ok(Box::new(MlDsa65PrivateKey::from_bytes(bytes)?)),
        KeyType::Ed25519MlDsa65 => Ok(Box::new(Ed25519MlDsa65PrivateKey::from_bytes(bytes)?)),
        KeyType::Ed25519 => {
            let key = Ed25519PrivateKey::from_bytes(bytes)?;
            Ok(Box::new(key))
        }
        KeyType::Secp256r1 => {
            let key = Secp256r1PrivateKey::from_bytes(bytes)?;
            Ok(Box::new(key))
        }
        KeyType::Bls12381 => Err(unsupported_key_type(key_type)),
    }
}

/// Parse a private key from a hex string
///
/// # Parameters
/// * `key_type` - The type of key
/// * `hex_str` - The hex-encoded key string
///
/// # Returns
/// A boxed private key implementing the PrivateKey trait
pub fn private_key_from_string(key_type: KeyType, hex_str: &str) -> Result<Box<dyn PrivateKey>> {
    let bytes = hex::decode(hex_str).map_err(|_| crypto_error("invalid private key hex format"))?;
    private_key_from_bytes(key_type, &bytes)
}

/// Parse a public key from bytes
///
/// # Parameters
/// * `key_type` - The type of key
/// * `bytes` - The raw key bytes
///
/// # Returns
/// A boxed public key implementing the PublicKey trait
pub fn public_key_from_bytes(
    key_type: KeyType,
    bytes: &[u8],
) -> Result<Box<dyn crate::keys::PublicKey>> {
    match key_type {
        KeyType::Secp256k1 => {
            let key = Secp256k1PublicKey::from_bytes(bytes)?;
            Ok(Box::new(key))
        }
        KeyType::Ed25519 => {
            let key = Ed25519PublicKey::from_bytes(bytes)?;
            Ok(Box::new(key))
        }
        KeyType::Secp256r1 => {
            let key = Secp256r1PublicKey::from_bytes(bytes)?;
            Ok(Box::new(key))
        }
        KeyType::MlDsa65 => Ok(Box::new(MlDsa65PublicKey::from_bytes(bytes)?)),
        KeyType::Ed25519MlDsa65 => Ok(Box::new(Ed25519MlDsa65PublicKey::from_bytes(bytes)?)),
        #[cfg(not(target_arch = "wasm32"))]
        KeyType::Bls12381 => {
            let key = BlsPublicKey::from_bytes(bytes)?;
            Ok(Box::new(key))
        }
        #[cfg(target_arch = "wasm32")]
        KeyType::Bls12381 => Err(unsupported_key_type(key_type)),
    }
}

/// Parse a public key from a hex string
///
/// # Parameters
/// * `key_type` - The type of key
/// * `hex_str` - The hex-encoded key string
///
/// # Returns
/// A boxed public key implementing the PublicKey trait
pub fn public_key_from_string(
    key_type: KeyType,
    hex_str: &str,
) -> Result<Box<dyn crate::keys::PublicKey>> {
    let bytes = hex::decode(hex_str).map_err(|e| {
        let preview = if hex_str.len() > 64 {
            format!(
                "{}...(truncated, length: {})",
                &hex_str[..hex_str.floor_char_boundary(64)],
                hex_str.len()
            )
        } else {
            hex_str.to_string()
        };
        crypto_error(format!("invalid hex string: {}, input: {}", e, preview))
    })?;
    public_key_from_bytes(key_type, &bytes)
}

/// Parse a public key from a hex string that is the key's one spelling: the
/// lowercase hex of its [`raw`](crate::keys::Key::raw) bytes.
///
/// A signed block records its signer's hex as written, so a spelling that
/// differs from the key's own (capitals, or an uncompressed point where the
/// key's raw form is compressed) gives other blocks, and a document another
/// ID, for the same key and content. `None` when `hex_str` is not a key of
/// `key_type`, or is one spelled any other way.
pub fn public_key_from_canonical_hex(
    key_type: KeyType,
    hex_str: &str,
) -> Option<Box<dyn crate::keys::PublicKey>> {
    let public = public_key_from_string(key_type, hex_str).ok()?;
    (hex::encode(public.raw()) == hex_str).then_some(public)
}
