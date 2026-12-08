//! The hybrid key envelope: X-Wing (X25519 + ML-KEM-768, FIPS 203) key
//! agreement, then HKDF-SHA256, AES-256-GCM and HMAC-SHA256.
//!
//! The recipient advertises a fresh X-Wing encapsulation key. The sender
//! encapsulates to it once and seals any number of payloads under the keys
//! the shared secret yields. X-Wing's combiner hashes both component secrets,
//! the X25519 ciphertext and the X25519 public key, so the shared secret is
//! unknown to anyone who lacks either component secret. The key schedule then
//! binds the version, the whole encapsulation key, the whole X-Wing
//! ciphertext (its ML-KEM part included) and the caller's context, so a key
//! derived for one exchange opens nothing in another. This is the
//! transcript-bound construction NIST SP 800-227 describes for composite
//! KEMs, over the X-Wing combiner. Decapsulation rejects a non-contributory
//! X25519 share.
//!
//! Wire values, every one led by [`ENVELOPE_VERSION`]:
//! - advertised recipient key: `version ‖ X-Wing encapsulation key (1216)`;
//! - encapsulation: `version ‖ X-Wing ciphertext (1120)`;
//! - sealed payload: `version ‖ nonce (12) ‖ AES-GCM ciphertext and tag ‖ HMAC (32)`.

mod error;
mod key;
mod schedule;

pub use error::EnvelopeError;
pub use key::{XWingDecapsulationKey, XWingEncapsulationKey};
pub use schedule::{EnvelopeOpener, EnvelopeSealer};

/// The version byte of the X-Wing envelope.
pub const ENVELOPE_VERSION: u8 = 2;

/// Bytes of an X-Wing encapsulation key.
pub const XWING_ENCAPSULATION_KEY_SIZE: usize = 1216;

/// Bytes of an X-Wing ciphertext.
pub const XWING_CIPHERTEXT_SIZE: usize = 1120;

/// Bytes of an advertised recipient key: the version and the encapsulation key.
pub const ADVERTISED_KEY_SIZE: usize = 1 + XWING_ENCAPSULATION_KEY_SIZE;

/// Bytes of an encapsulation on the wire: the version and the ciphertext.
pub const ENCAPSULATION_SIZE: usize = 1 + XWING_CIPHERTEXT_SIZE;

/// Bytes a sealed payload adds to its plaintext: version, nonce, GCM tag and HMAC.
pub const SEALED_OVERHEAD: usize = 1 + 12 + 16 + 32;

/// Bytes of a bare X25519 public key, the classical envelope's recipient key.
pub(crate) const CLASSICAL_KEY_SIZE: usize = 32;

#[cfg(test)]
mod tests;
