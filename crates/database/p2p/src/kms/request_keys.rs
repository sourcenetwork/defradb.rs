//! How many keys one KMS request may ask for when raw publishes are bounded.
//!
//! A request carries one CID per key, and its reply one CID and one sealed
//! key block per key, inside the response envelope, plus one X-Wing
//! encapsulation for the whole reply. The reply is the larger, so it sets the
//! limit. Both sizes are measured against real encodings in
//! `tests/kms/request_keys.rs`.

use crypto::encryption::hybrid_ecies::{ENCAPSULATION_SIZE, ENVELOPE_OVERHEAD};

/// What a reply's envelope holds besides its keys: 126 bytes measured with
/// no key (the envelope's map, its request ID, empty error and sender, the
/// reply's map, and the bytes its list and data headers grow by as keys are
/// added), plus the reply's X-Wing encapsulation and its three-byte header.
pub(super) const REPLY_FIXED: usize = 126 + 3 + ENCAPSULATION_SIZE;

/// Each key adds its 36-byte CID, a two-byte CID header, the 39-byte
/// `Encryption` record, 60 bytes of AES-GCM nonce and tag and HMAC, the
/// envelope's version byte, and a two-byte record header.
pub(super) const REPLY_PER_KEY: usize = 36 + 2 + 39 + 60 + ENVELOPE_OVERHEAD + 2;

/// The most keys whose reply fits `limit` bytes.
pub(super) fn keys_per_request(limit: usize) -> usize {
    limit.saturating_sub(REPLY_FIXED) / REPLY_PER_KEY
}

#[cfg(test)]
#[path = "../../tests/kms/request_keys.rs"]
mod tests;
