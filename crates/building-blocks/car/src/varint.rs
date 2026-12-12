//! LEB128 varints, the length prefix of every CAR section.
//!
//! [`decode`] refuses an encoding that is not minimal — a final zero byte after
//! a continuation byte adds nothing to the value — and a value that does not fit
//! `u64`, as `unsigned-varint` 0.8 does.

use crate::error::{Error, Result};

/// The most bytes a `u64` varint takes.
pub const MAX_LEN: usize = 10;

/// The bytes the minimal LEB128 encoding of `value` takes.
pub fn encoded_len(value: u64) -> usize {
    let mut len = 1;
    let mut value = value >> 7;
    while value != 0 {
        len += 1;
        value >>= 7;
    }
    len
}

/// Appends the minimal LEB128 encoding of `value` to `out`.
pub fn encode_into(value: u64, out: &mut Vec<u8>) {
    let mut value = value;
    while value >= 0x80 {
        out.push((value as u8 & 0x7f) | 0x80);
        value >>= 7;
    }
    out.push(value as u8);
}

/// The value of the varint at the front of `bytes`, and the bytes after it.
///
/// `Ok(None)` means the bytes hold only the start of a varint and more are
/// needed; a malformed or oversized varint is an error.
pub fn decode(bytes: &[u8]) -> Result<Option<(u64, &[u8])>> {
    let mut value = 0u64;
    for (index, &byte) in bytes.iter().enumerate() {
        if index == MAX_LEN - 1 && (byte & 0x80 != 0 || byte & 0x7f > 1) {
            // The tenth byte carries the u64's last bit; a continuation there,
            // or more than that one bit, is a value the type cannot hold.
            return Err(Error::VarintOverflow);
        }
        value |= u64::from(byte & 0x7f) << (index * 7);
        if byte & 0x80 == 0 {
            if byte == 0 && index > 0 {
                // The same value is written more shortly without this byte.
                return Err(Error::VarintNotMinimal);
            }
            return Ok(Some((value, &bytes[index + 1..])));
        }
    }
    Ok(None)
}
