//! The hybrid key envelope on the KMS wire.
//!
//! A requester makes a fresh X-Wing key pair for each request and advertises
//! its encapsulation key, led by the envelope version, in the request's
//! `EphemeralPublicKey` field. A bare 32-byte X25519 key there is the
//! classical request, which is refused, and so is any other version: the
//! responder answers with a refusal and no key material. An older responder
//! cannot read the advertised key as an X25519 key, so it cannot answer a
//! hybrid request with the classical envelope either.
//!
//! The responder encapsulates once per reply and puts the encapsulation,
//! led by the version, in the reply's `EphemeralPublicKey` field. Each
//! released encryption block is sealed under the reply's keys with its CID as
//! the associated data. The key schedule binds the requester's advertised
//! key and the responder's peer id, as the classical envelope's AAD did
//! (`make_associated_data`).

use crypto::{EnvelopeError, EnvelopeOpener, EnvelopeSealer, XWingDecapsulationKey};
use crypto::XWingEncapsulationKey;

use crate::error::{Error, Result};

/// The prefix of a refusal's text on the wire, followed by its reason.
const REFUSAL_PREFIX: &str = "key envelope refused: ";

/// The context both sides bind: `base64_std(requester_key ‖ peer_id_utf8)`,
/// the layout of Go's `makeAssociatedData`, over the requester's advertised
/// key and the responder's peer id.
pub(crate) fn make_associated_data(requester_key: &[u8], peer_id: &str) -> Vec<u8> {
    use base64::Engine;
    let mut joined = Vec::with_capacity(requester_key.len() + peer_id.len());
    joined.extend_from_slice(requester_key);
    joined.extend_from_slice(peer_id.as_bytes());
    base64::engine::general_purpose::STANDARD
        .encode(joined)
        .into_bytes()
}

/// The responder's side: reads the requester's advertised key and
/// encapsulates to it, binding the responder's `peer_id`. A request that
/// advertises no X-Wing key is refused before any key is looked at.
pub(crate) fn seal_reply(
    advertised: &[u8],
    peer_id: &str,
) -> Result<(EnvelopeSealer, Vec<u8>)> {
    let recipient = XWingEncapsulationKey::from_advertised(advertised)?;
    let (sealer, encapsulation) =
        EnvelopeSealer::encapsulate(&recipient, &make_associated_data(advertised, peer_id));
    Ok((sealer, encapsulation.to_vec()))
}

/// The requester's side: decapsulates a reply's encapsulation with this
/// request's key, binding the responder's `peer_id`.
pub(crate) fn open_reply(
    recipient: &XWingDecapsulationKey,
    encapsulation: &[u8],
    peer_id: &str,
) -> Result<EnvelopeOpener> {
    let advertised = recipient.encapsulation_key().advertise();
    Ok(EnvelopeOpener::decapsulate(
        recipient,
        encapsulation,
        &make_associated_data(&advertised, peer_id),
    )?)
}

/// The envelope refusal a peer's error text carries, if it is one. A
/// responder refuses only what it reads from the request: a missing, bare
/// X25519, invalid or unknown-version key.
pub fn refusal_from_wire(text: &str) -> Option<EnvelopeError> {
    let reason = text.strip_prefix(REFUSAL_PREFIX)?;
    [
        EnvelopeError::MissingRecipientKey,
        EnvelopeError::ClassicalRecipientKey,
        EnvelopeError::InvalidRecipientKey,
    ]
    .into_iter()
    .find(|refusal| refusal.to_string() == reason)
    .or_else(|| {
        let version = reason.strip_prefix("unsupported envelope version ")?;
        version.parse().ok().map(EnvelopeError::UnsupportedVersion)
    })
}

impl From<EnvelopeError> for Error {
    fn from(refusal: EnvelopeError) -> Self {
        Error::KeyEnvelope(refusal)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn make_associated_data_keeps_go_layout() {
        use base64::Engine;
        let key = [7u8; 1217];
        let mut joined = key.to_vec();
        joined.extend_from_slice(b"peer-xyz");
        let expected = base64::engine::general_purpose::STANDARD
            .encode(&joined)
            .into_bytes();
        assert_eq!(make_associated_data(&key, "peer-xyz"), expected);
    }

    #[test]
    fn a_reply_sealed_for_a_request_opens_with_its_key() {
        let recipient = XWingDecapsulationKey::generate();
        let advertised = recipient.encapsulation_key().advertise();
        let (sealer, encapsulation) = seal_reply(&advertised, "peer").unwrap();
        let block = sealer.seal(b"encryption block", b"cid");
        let opener = open_reply(&recipient, &encapsulation, "peer").unwrap();
        assert_eq!(
            opener.open(&block, b"cid").unwrap().as_slice(),
            b"encryption block"
        );
    }

    #[test]
    fn a_reply_bound_to_another_peer_does_not_open() {
        let recipient = XWingDecapsulationKey::generate();
        let advertised = recipient.encapsulation_key().advertise();
        let (sealer, encapsulation) = seal_reply(&advertised, "peer-a").unwrap();
        let block = sealer.seal(b"encryption block", b"cid");
        let opener = open_reply(&recipient, &encapsulation, "peer-b").unwrap();
        assert_eq!(
            opener.open(&block, b"cid").unwrap_err(),
            EnvelopeError::Authentication
        );
    }

    #[test]
    fn a_classical_or_missing_key_is_refused_with_its_reason() {
        let refused = |advertised: &[u8]| match seal_reply(advertised, "peer") {
            Err(Error::KeyEnvelope(refusal)) => refusal,
            Err(other) => panic!("another error: {other}"),
            Ok(_) => panic!("sealed for {} bytes", advertised.len()),
        };
        assert_eq!(refused(&[]), EnvelopeError::MissingRecipientKey);
        assert_eq!(refused(&[9; 32]), EnvelopeError::ClassicalRecipientKey);
        let mut advertised = XWingDecapsulationKey::generate()
            .encapsulation_key()
            .advertise();
        advertised[0] = 3;
        assert_eq!(refused(&advertised), EnvelopeError::UnsupportedVersion(3));
    }

    #[test]
    fn every_refusal_a_responder_sends_reads_back() {
        for refusal in [
            EnvelopeError::MissingRecipientKey,
            EnvelopeError::ClassicalRecipientKey,
            EnvelopeError::InvalidRecipientKey,
            EnvelopeError::UnsupportedVersion(3),
        ] {
            let text = Error::KeyEnvelope(refusal).to_string();
            assert_eq!(refusal_from_wire(&text), Some(refusal), "{text}");
        }
        assert_eq!(refusal_from_wire("key unavailable"), None);
        assert_eq!(
            refusal_from_wire("key envelope refused: authentication failed"),
            None
        );
    }
}
