//! AES-256-GCM encryption and decryption
//!
//! This module provides authenticated encryption using AES-256-GCM (Galois/Counter Mode).
//! AES-GCM provides both confidentiality and authenticity through authenticated encryption
//! with associated data (AEAD).

use std::ops::Range;

use aes_gcm::{
    aead::{Aead, AeadInOut, KeyInit, Payload},
    Aes256Gcm, Nonce, Tag,
};

use crate::Result;

use crate::error::{ciphertext_too_short, invalid_aes_key_size, invalid_nonce_size};
use crate::types::{AES_KEY_SIZE, AES_NONCE_SIZE, AES_TAG_SIZE};

use super::nonce::{generate_nonce, generate_random_nonce};

/// Encrypt data using AES-256-GCM
///
/// # Parameters
/// * `plaintext` - The data to encrypt
/// * `key` - The AES-256 encryption key (must be 32 bytes)
/// * `additional_data` - Additional authenticated data (AAD) for authentication context
/// * `prepend_nonce` - If true, prepends the nonce to the ciphertext output
///
/// # Returns
/// A tuple containing:
/// - The ciphertext (with nonce prepended if `prepend_nonce` is true)
/// - The generated nonce (12 bytes)
///
/// # Example
/// ```ignore
/// let key = generate_aes256()?;
/// let plaintext = b"secret message";
/// let aad = b"context";
///
/// let (ciphertext, nonce) = encrypt_aes(plaintext, &key, aad, true)?;
/// ```
pub fn encrypt_aes(
    plaintext: &[u8],
    key: &[u8],
    additional_data: &[u8],
    prepend_nonce: bool,
) -> Result<(Vec<u8>, Vec<u8>)> {
    // Validate key size
    if key.len() != AES_KEY_SIZE {
        return Err(invalid_aes_key_size(key.len()));
    }

    // Generate nonce
    let nonce_bytes = generate_nonce()?;
    #[allow(deprecated)]
    let nonce = Nonce::from_slice(&nonce_bytes);

    // Create cipher
    let cipher = Aes256Gcm::new_from_slice(key)
        .map_err(|e| crate::error::crypto_error(format!("failed to create cipher: {:?}", e)))?;

    // Prepare payload with AAD
    let payload = Payload {
        msg: plaintext,
        aad: additional_data,
    };

    // Encrypt
    let ciphertext = cipher
        .encrypt(nonce, payload)
        .map_err(|e| crate::error::crypto_error(format!("encryption failed: {:?}", e)))?;

    // Prepend nonce if requested
    let output = if prepend_nonce {
        let mut result = Vec::with_capacity(AES_NONCE_SIZE + ciphertext.len());
        result.extend_from_slice(&nonce_bytes);
        result.extend_from_slice(&ciphertext);
        result
    } else {
        ciphertext
    };

    Ok((output, nonce_bytes.to_vec()))
}

/// Decrypt data using AES-256-GCM
///
/// # Parameters
/// * `nonce` - The nonce used for encryption (if None, extracts from ciphertext)
/// * `ciphertext` - The encrypted data
/// * `key` - The AES-256 decryption key (must be 32 bytes)
/// * `additional_data` - Additional authenticated data (must match encryption AAD)
///
/// # Returns
/// The decrypted plaintext
///
/// # Example
/// ```ignore
/// let key = generate_aes256()?;
/// let (ciphertext, nonce) = encrypt_aes(plaintext, &key, aad, false)?;
/// let decrypted = decrypt_aes(Some(&nonce), &ciphertext, &key, aad)?;
/// assert_eq!(plaintext, decrypted);
/// ```
pub fn decrypt_aes(
    nonce: Option<&[u8]>,
    ciphertext: &[u8],
    key: &[u8],
    additional_data: &[u8],
) -> Result<Vec<u8>> {
    // Validate key size
    if key.len() != AES_KEY_SIZE {
        return Err(invalid_aes_key_size(key.len()));
    }

    // Extract or validate nonce
    let (nonce_bytes, ciphertext_data) = if let Some(nonce_data) = nonce {
        // Nonce provided separately
        if nonce_data.len() != AES_NONCE_SIZE {
            return Err(invalid_nonce_size(nonce_data.len()));
        }
        (nonce_data, ciphertext)
    } else {
        // Nonce prepended to ciphertext
        if ciphertext.len() < AES_NONCE_SIZE {
            return Err(ciphertext_too_short());
        }
        let (nonce_data, ct) = ciphertext.split_at(AES_NONCE_SIZE);
        (nonce_data, ct)
    };

    #[allow(deprecated)]
    let nonce = Nonce::from_slice(nonce_bytes);

    // Create cipher
    let cipher = Aes256Gcm::new_from_slice(key)
        .map_err(|e| crate::error::crypto_error(format!("failed to create cipher: {:?}", e)))?;

    // Prepare payload with AAD
    let payload = Payload {
        msg: ciphertext_data,
        aad: additional_data,
    };

    // Decrypt
    let plaintext = cipher
        .decrypt(nonce, payload)
        .map_err(|_| crate::error::crypto_error("decryption failed"))?;

    Ok(plaintext)
}

/// Seals what `sealed` holds between its nonce and its tag, and writes both there.
///
/// The nonce is random even when a test asks for a fixed one: a key that seals many
/// blocks must not repeat it.
pub fn encrypt_aes_in_place(sealed: &mut [u8], key: &[u8], additional_data: &[u8]) -> Result<()> {
    if key.len() != AES_KEY_SIZE {
        return Err(invalid_aes_key_size(key.len()));
    }
    if sealed.len() < AES_NONCE_SIZE + AES_TAG_SIZE {
        return Err(ciphertext_too_short());
    }
    let end = sealed.len() - AES_TAG_SIZE;
    let (sealed, tag) = sealed.split_at_mut(end);
    let (nonce, text) = sealed.split_at_mut(AES_NONCE_SIZE);
    nonce.copy_from_slice(&generate_random_nonce()?);
    let failed = || crate::error::crypto_error("encryption failed");
    let nonce = Nonce::try_from(&*nonce).map_err(|_| failed())?;
    let tag_out = Aes256Gcm::new_from_slice(key)
        .map_err(|_| invalid_aes_key_size(key.len()))?
        .encrypt_inout_detached(&nonce, additional_data, text.into())
        .map_err(|_| failed())?;
    tag.copy_from_slice(&tag_out);
    Ok(())
}

/// Decrypts, in place, what [`encrypt_aes`] encrypted with the nonce prepended.
///
/// # Returns
/// Where in `sealed` the plaintext lies.
pub fn decrypt_aes_in_place(
    sealed: &mut [u8],
    key: &[u8],
    additional_data: &[u8],
) -> Result<Range<usize>> {
    if key.len() != AES_KEY_SIZE {
        return Err(invalid_aes_key_size(key.len()));
    }
    if sealed.len() < AES_NONCE_SIZE + AES_TAG_SIZE {
        return Err(ciphertext_too_short());
    }
    let end = sealed.len() - AES_TAG_SIZE;
    let (sealed, tag) = sealed.split_at_mut(end);
    let (nonce, text) = sealed.split_at_mut(AES_NONCE_SIZE);
    let failed = || crate::error::crypto_error("decryption failed");
    let nonce = Nonce::try_from(&*nonce).map_err(|_| failed())?;
    let tag = Tag::try_from(&*tag).map_err(|_| failed())?;
    Aes256Gcm::new_from_slice(key)
        .map_err(|_| invalid_aes_key_size(key.len()))?
        .decrypt_inout_detached(&nonce, additional_data, text.into(), &tag)
        .map_err(|_| failed())?;
    Ok(AES_NONCE_SIZE..end)
}

#[cfg(test)]
mod tests {
    use serial_test::serial;

    use super::*;
    use crate::encryption::nonce::{deterministic_nonce_enabled, set_deterministic_nonce};

    fn sealed(plain: &[u8], key: &[u8], additional_data: &[u8]) -> Vec<u8> {
        let mut sealed = vec![0u8; plain.len() + AES_NONCE_SIZE + AES_TAG_SIZE];
        sealed[AES_NONCE_SIZE..AES_NONCE_SIZE + plain.len()].copy_from_slice(plain);
        encrypt_aes_in_place(&mut sealed, key, additional_data).expect("seal");
        sealed
    }

    #[test]
    #[mantra_macros::req_test("defra.piece.access.encrypted")]
    fn what_is_sealed_in_place_opens_in_place() {
        let key = [7u8; AES_KEY_SIZE];
        let plain = b"a sealed block";
        let mut stored = sealed(plain, &key, b"number 1");
        let at = decrypt_aes_in_place(&mut stored, &key, b"number 1").expect("opens");
        assert_eq!(&stored[at], &plain[..]);

        let mut stored = sealed(plain, &key, b"number 1");
        assert!(decrypt_aes_in_place(&mut stored, &key, b"number 2").is_err());
    }

    #[test]
    #[serial]
    #[mantra_macros::req_test("defra.piece.access.encrypted")]
    fn two_seals_of_one_text_differ_even_with_a_fixed_nonce() {
        let key = [9u8; AES_KEY_SIZE];
        let plain = b"the same text again";
        assert_ne!(
            sealed(plain, &key, b"number 1"),
            sealed(plain, &key, b"number 1")
        );

        let saved = deterministic_nonce_enabled();
        set_deterministic_nonce(true);
        let first = sealed(plain, &key, b"number 1");
        let second = sealed(plain, &key, b"number 1");
        set_deterministic_nonce(saved);
        assert_ne!(first, second);
    }
}
