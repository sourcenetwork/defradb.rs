//! AES-256-GCM encryption and decryption
//!
//! This module provides authenticated encryption using AES-256-GCM (Galois/Counter Mode).
//! AES-GCM provides both confidentiality and authenticity through authenticated encryption
//! with associated data (AEAD).

use aes_gcm::{
    aead::{Aead, KeyInit, Payload},
    Aes256Gcm, Nonce,
};

use crate::Result;

use crate::error::{ciphertext_too_short, invalid_aes_key_size, invalid_nonce_size};
use crate::types::{AES_KEY_SIZE, AES_NONCE_SIZE};

use super::nonce::generate_nonce;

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

/// The bytes are not authenticated: the caller must have checked them another way.
pub fn decrypt_aes_range(key: &[u8], nonce: &[u8], offset: u64, bytes: &mut [u8]) -> Result<()> {
    use ctr::cipher::{KeyIvInit, StreamCipher, StreamCipherSeek};
    if key.len() != AES_KEY_SIZE {
        return Err(invalid_aes_key_size(key.len()));
    }
    if nonce.len() != AES_NONCE_SIZE {
        return Err(invalid_nonce_size(nonce.len()));
    }
    // GCM spends counter 1 on the tag, so the data starts at 2.
    let mut start = [0u8; 16];
    start[..AES_NONCE_SIZE].copy_from_slice(nonce);
    start[15] = 2;
    let failed = |error: &dyn std::fmt::Display| {
        crate::error::crypto_error(format!("range decryption failed: {error}"))
    };
    let mut cipher = ctr::Ctr32BE::<aes::Aes256>::new_from_slices(key, &start)
        .map_err(|error| failed(&error))?;
    cipher.try_seek(offset).map_err(|error| failed(&error))?;
    cipher
        .try_apply_keystream(bytes)
        .map_err(|error| failed(&error))
}

#[cfg(test)]
mod tests {
    use super::*;

    const KEY: [u8; 32] = [7u8; 32];
    const PLAIN_LEN: usize = 100_000;

    fn plain() -> Vec<u8> {
        let mut state = 0x9e37_79b9_7f4a_7c15_u64;
        (0..PLAIN_LEN)
            .map(|_| {
                state = state
                    .wrapping_mul(6364136223846793005)
                    .wrapping_add(1442695040888963407);
                (state >> 33) as u8
            })
            .collect()
    }

    /// The sealed bytes without the tag, and the nonce.
    fn sealed(plain: &[u8]) -> (Vec<u8>, Vec<u8>) {
        let (ciphertext, nonce) = encrypt_aes(plain, &KEY, &[], false).expect("seal");
        let body = ciphertext[..ciphertext.len() - 16].to_vec();
        (body, nonce)
    }

    #[test]
    fn ranges_of_a_sealed_value_decrypt_to_the_plaintext() {
        let plain = plain();
        let (ciphertext, nonce) = sealed(&plain);
        for (offset, len) in [
            (0u64, 1usize),
            (0, 16),
            (1, 31),
            (15, 2),
            (4096, 5000),
            (99_999, 1),
        ] {
            let start = offset as usize;
            let mut bytes = ciphertext[start..start + len].to_vec();
            decrypt_aes_range(&KEY, &nonce, offset, &mut bytes).expect("a range");
            assert_eq!(bytes, plain[start..start + len], "range ({offset}, {len})");
        }
    }

    #[test]
    fn a_wrong_size_key_or_nonce_is_refused() {
        let mut bytes = [0u8; 4];
        let key = decrypt_aes_range(&[0u8; 31], &[0u8; 12], 0, &mut bytes).unwrap_err();
        assert_eq!(key.to_string(), invalid_aes_key_size(31).to_string());
        let nonce = decrypt_aes_range(&KEY, &[0u8; 11], 0, &mut bytes).unwrap_err();
        assert_eq!(nonce.to_string(), invalid_nonce_size(11).to_string());
    }
}
