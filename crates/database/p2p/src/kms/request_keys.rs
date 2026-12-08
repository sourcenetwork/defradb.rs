//! How many keys one KMS request may ask for when raw publishes are bounded.
//!
//! A request carries one CID per key, and its reply one CID and one
//! ECIES-wrapped key block per key, inside the response envelope. The reply
//! is the larger, so it sets the limit. Both sizes are measured against real
//! encodings in `tests/kms/request_keys.rs`.

/// What a reply's envelope holds besides its keys: 152 bytes measured with
/// no key (the envelope's map, its request ID, empty error and sender, the
/// reply's map and the responder's ephemeral key), plus the bytes its list
/// and data headers grow by as keys are added.
pub(super) const REPLY_FIXED: usize = 160;

/// Each key adds its 36-byte CID, a two-byte CID header, the 39-byte
/// `Encryption` record, 60 bytes of AES-GCM and HMAC sealing, the hybrid
/// envelope header, and a three-byte record header.
pub(super) const REPLY_PER_KEY: usize =
    36 + 2 + 39 + 60 + crypto::encryption::hybrid_ecies::ENVELOPE_OVERHEAD + 3;

/// The most keys whose reply fits `limit` bytes.
pub(super) fn keys_per_request(limit: usize) -> usize {
    limit.saturating_sub(REPLY_FIXED) / REPLY_PER_KEY
}

#[cfg(test)]
#[path = "../../tests/kms/request_keys.rs"]
mod tests;
