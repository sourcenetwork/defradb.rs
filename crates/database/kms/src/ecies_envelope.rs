//! Refusals of the X-Wing envelopes in peer key exchanges.
//!
//! A reply's keys bind the responder's peer id, and each sealed block binds
//! the CID it was requested under (`crypto::encryption::hybrid_ecies`).

use crypto::types::X25519_PUBLIC_KEY_SIZE;

use crate::error::Error;

/// The error for a requester key the crypto layer refused: a bare X25519
/// key, as a classical peer sends, needs the hybrid key; anything else is
/// read as [`envelope_error`] reads it.
pub(crate) fn request_refusal(key: &[u8], error: crypto::Error) -> Error {
    if key.len() == X25519_PUBLIC_KEY_SIZE {
        return Error::HybridKeyRequired;
    }
    envelope_error(error)
}

/// A value of another version or shape, the version 1 format included, is
/// unsupported; any other failure is a crypto failure.
pub(crate) fn envelope_error(error: crypto::Error) -> Error {
    match error {
        crypto::Error::UnsupportedEnvelope => Error::UnsupportedEnvelope,
        other => Error::Crypto(other.to_string()),
    }
}

/// The refusal a peer's error text names, if it is one.
pub fn refusal_from_wire(text: &str) -> Option<Error> {
    [Error::HybridKeyRequired, Error::UnsupportedEnvelope]
        .into_iter()
        .find(|refusal| refusal.to_string() == text)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_refusal_a_responder_sends_reads_back() {
        for refusal in [Error::HybridKeyRequired, Error::UnsupportedEnvelope] {
            let text = refusal.to_string();
            assert_eq!(refusal_from_wire(&text).map(|e| e.to_string()), Some(text));
        }
        assert!(refusal_from_wire("key unavailable").is_none());
    }

    #[test]
    fn a_classical_key_needs_the_hybrid_key_and_another_version_is_unsupported() {
        let unsupported = || crypto::Error::UnsupportedEnvelope;
        assert!(matches!(
            request_refusal(&[9; 32], unsupported()),
            Error::HybridKeyRequired
        ));
        assert!(matches!(
            request_refusal(&[1; 1216], unsupported()),
            Error::UnsupportedEnvelope
        ));
        assert!(matches!(
            request_refusal(&[2; 1217], crypto::error::crypto_error("invalid")),
            Error::Crypto(_)
        ));
    }
}
