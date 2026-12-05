//! The parsers for the 32-byte AES keys the keyring holds: one each for start
//! and for the wizard deciding whether a stored key can be kept.

use crate::error::{Error, Result};

/// The AES-256 key `bytes` holds, stored under `name`.
pub(crate) fn aes_key(name: &str, bytes: &[u8]) -> Result<[u8; 32]> {
    <[u8; 32]>::try_from(bytes).map_err(|_| {
        Error::Keyring(format!(
            "keyring {name} must be 32 bytes, got {}",
            bytes.len()
        ))
    })
}

/// The retired at-rest keys `bytes` holds, stored under `name`: one or more
/// 32-byte keys, back to back.
pub(crate) fn previous_keys(name: &str, bytes: &[u8]) -> Result<Vec<[u8; 32]>> {
    let (keys, rest) = bytes.as_chunks::<32>();
    if !rest.is_empty() || keys.is_empty() {
        return Err(Error::Keyring(format!(
            "keyring {name} must hold one or more 32-byte keys, got {} bytes",
            bytes.len()
        )));
    }
    Ok(keys.to_vec())
}
