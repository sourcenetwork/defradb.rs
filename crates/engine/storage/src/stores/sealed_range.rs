//! A sealed value read whole or by range. Its stored bytes are nonce, ciphertext, tag.
//!
//! Only a whole read can check the tag. A range trusts the pieces, which were
//! checked against their hashes when stored.

use std::ops::Range;

use defra_core::SealRef;

use crate::stores::piece_range::{RangeError, ValueRange};
use crate::stores::piece_store::{PieceError, PieceStore};

/// The bytes a sealed value grows by: its 12-byte nonce and 16-byte tag.
const OVERHEAD: u64 = 28;

/// How many plain bytes `stored` sealed bytes hold.
pub fn plain_len(stored: u64) -> Option<u64> {
    stored.checked_sub(OVERHEAD)
}

/// The stored bytes [`read_sealed`] reads for `len` plain bytes from `offset`, of a
/// value of `stored` stored bytes.
pub fn sealed_ranges(offset: u64, len: u64, stored: u64) -> Vec<Range<u64>> {
    let size = stored.saturating_sub(OVERHEAD);
    if offset >= size || len == 0 {
        return Vec::new();
    }
    if offset == 0 && len >= size {
        return std::iter::once(0..stored).collect();
    }
    let kept = len.min(size - offset);
    vec![0..12, offset + 12..offset + 12 + kept]
}

/// `len` plain bytes of the sealed value `seal` names, from plain `offset`.
pub async fn read_sealed(
    store: &PieceStore,
    seal: SealRef,
    offset: u64,
    len: u64,
) -> crate::Result<Vec<u8>> {
    let key = store
        .seal(seal)
        .await?
        .ok_or(PieceError::MissingSeal { root: seal.root })?;
    let list = store.require_list(seal.root).await?;
    let stored = list.total_len();
    let size = stored
        .checked_sub(OVERHEAD)
        .ok_or(PieceError::SealedLength {
            root: seal.root,
            stored,
        })?;
    let value = ValueRange::new(store.clone(), list);
    // An empty value answers the empty range at its start, as a clear one does.
    if size == 0 && offset == 0 && len == 0 {
        return Ok(Vec::new());
    }
    if offset >= size {
        return Err(RangeError::PastEnd { offset, size }.into());
    }
    if offset == 0 && len >= size {
        let bytes = value.read(0, stored).await?;
        return crypto::encryption::aes::decrypt_aes(None, &bytes, key.as_bytes(), &[])
            .map_err(|_| PieceError::SealBroken { root: seal.root }.into());
    }
    if len == 0 {
        return Ok(Vec::new());
    }
    let nonce = value.read(0, 12).await?;
    // Stop before the tag, which is not part of the value.
    let kept = len.min(size - offset);
    let mut bytes = value.read(offset + 12, kept).await?;
    crypto::encryption::aes::decrypt_aes_range(key.as_bytes(), &nonce, offset, &mut bytes)
        .map_err(|_| crate::Error::from(PieceError::SealBroken { root: seal.root }))?;
    Ok(bytes)
}

#[cfg(all(test, not(target_arch = "wasm32")))]
#[path = "sealed_range_tests.rs"]
mod tests;
