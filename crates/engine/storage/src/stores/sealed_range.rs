//! A sealed value read whole or by range. It is stored in blocks, each with its
//! own nonce and tag, so a range is checked like a whole read.

use std::ops::Range;

use defra_core::{PieceKey, SealRef};

use crate::stores::piece_range::{RangeError, ValueRange};
use crate::stores::piece_store::{PieceError, PieceStore};

/// The stored bytes of a full block. The last block may be shorter.
const BLOCK: u64 = 64 * 1024;

/// The bytes a block grows by: its 12-byte nonce and 16-byte tag.
const OVERHEAD: u64 = 28;

/// The plain bytes of a full block.
const PLAIN: u64 = BLOCK - OVERHEAD;

/// How many bytes `plain` bytes are stored as.
pub fn sealed_len(plain: u64) -> u64 {
    plain + OVERHEAD * plain.div_ceil(PLAIN).max(1)
}

/// How many plain bytes `stored` sealed bytes hold.
pub fn plain_len(stored: u64) -> Option<u64> {
    let plain = stored.checked_sub(OVERHEAD * stored.div_ceil(BLOCK))?;
    (stored > 0 && sealed_len(plain) == stored).then_some(plain)
}

/// The stored bytes of `plain`, sealed with `key`.
pub fn seal_blocks(plain: &[u8], key: &PieceKey) -> crate::Result<Vec<u8>> {
    let mut stored = Vec::with_capacity(sealed_len(plain.len() as u64) as usize);
    let mut seal = |number: u64, block: &[u8]| -> crate::Result<()> {
        // The number keeps a block from opening in another block's place.
        let (sealed, _nonce) = crypto::encryption::aes::encrypt_aes(
            block,
            key.as_bytes(),
            &number.to_be_bytes(),
            true,
        )
        .map_err(PieceError::Seal)?;
        stored.extend_from_slice(&sealed);
        Ok(())
    };
    if plain.is_empty() {
        seal(0, &[])?;
    } else {
        for (number, block) in plain.chunks(PLAIN as usize).enumerate() {
            seal(number as u64, block)?;
        }
    }
    Ok(stored)
}

/// The stored bytes [`read_sealed`] reads for `len` plain bytes from `offset`, of a
/// value of `stored` stored bytes.
pub fn sealed_ranges(offset: u64, len: u64, stored: u64) -> Vec<Range<u64>> {
    let Some(size) = plain_len(stored) else {
        return Vec::new();
    };
    if len == 0 || offset >= size {
        return Vec::new();
    }
    let end = offset.saturating_add(len).min(size);
    let start = offset / PLAIN * BLOCK;
    let stop = ((end - 1) / PLAIN + 1) * BLOCK;
    vec![start..stop.min(stored)]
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
    let size = plain_len(stored).ok_or(PieceError::SealedLength {
        root: seal.root,
        stored,
    })?;
    // An empty value answers the empty range at its start, as a clear one does.
    if size == 0 && offset == 0 && len == 0 {
        return Ok(Vec::new());
    }
    if offset >= size {
        return Err(RangeError::PastEnd { offset, size }.into());
    }
    if len == 0 {
        return Ok(Vec::new());
    }
    let Some(range) = sealed_ranges(offset, len, stored).into_iter().next() else {
        return Ok(Vec::new());
    };
    let first = range.start / BLOCK;
    let bytes = ValueRange::new(store.clone(), list)
        .read(range.start, range.end - range.start)
        .await?;
    let mut plain = Vec::with_capacity(bytes.len());
    for (index, block) in bytes.chunks(BLOCK as usize).enumerate() {
        let number = first + index as u64;
        let opened = crypto::encryption::aes::decrypt_aes(
            None,
            block,
            key.as_bytes(),
            &number.to_be_bytes(),
        )
        .map_err(|_| PieceError::SealBroken { root: seal.root })?;
        plain.extend_from_slice(&opened);
    }
    let end = offset.saturating_add(len).min(size);
    let skip = (offset - first * PLAIN) as usize;
    plain.truncate(skip + (end - offset) as usize);
    plain.drain(..skip);
    Ok(plain)
}

#[cfg(all(test, not(target_arch = "wasm32")))]
#[path = "sealed_range_tests.rs"]
mod tests;
