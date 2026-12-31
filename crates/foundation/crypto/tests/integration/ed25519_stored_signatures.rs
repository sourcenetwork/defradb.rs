//! Replays the Ed25519 signatures already stored in the repo's fixtures through
//! the strict check, so data written before it still verifies.
//!
//! The fixtures are the Go-generated vectors of `go_compat_keys.rs` and the Go
//! signature block of `go_compat_serialization.rs`. None of them is edited here.

use crypto::keys::ed25519::Ed25519PublicKey;
use crypto::keys::PublicKey;
use ed25519_dalek::Signature;

use crate::go_compat_keys::{
    ED25519_1KB_MESSAGE_SIGNATURE, ED25519_BINARY_MESSAGE, ED25519_BINARY_MESSAGE_SIGNATURE,
    ED25519_EMPTY_MESSAGE, ED25519_EMPTY_MESSAGE_SIGNATURE, ED25519_SIGNATURE,
    ED25519_SINGLE_BYTE_MESSAGE, ED25519_SINGLE_BYTE_SIGNATURE, ED25519_TEST_MESSAGE,
    ED25519_UNICODE_SIGNATURE, UNICODE_MESSAGE,
};
use crate::go_compat_serialization::{
    ED25519_PUBLIC_KEY, ED25519_SIG_BLOCK_CBOR, MERKLE_TEST_BLOCK_CBOR,
};

/// The key passes the checks on reading it, and the signature verifies both through
/// the key's `verify` and directly under dalek's strict rules.
fn assert_replays(key_bytes: &[u8], message: &[u8], signature: &[u8], what: &str) {
    let key = Ed25519PublicKey::from_bytes(key_bytes)
        .unwrap_or_else(|error| panic!("{what}: the stored key is refused: {error}"));
    assert!(
        key.verify(message, signature)
            .unwrap_or_else(|error| panic!("{what}: verify refused the signature: {error}")),
        "{what}: verify did not accept the signature"
    );

    let signature: [u8; 64] = signature
        .try_into()
        .unwrap_or_else(|_| panic!("{what}: a stored signature is not 64 bytes"));
    key.underlying()
        .verify_strict(message, &Signature::from_bytes(&signature))
        .unwrap_or_else(|error| panic!("{what}: the strict check refused the signature: {error}"));
}

#[test]
#[mantra_macros::req_test("defra.signature.ed25519_strict")]
fn stored_go_signature_vectors_verify_strictly() {
    let long_message = vec![b'A'; 1024];
    let vectors: [(&str, &[u8], &[u8]); 6] = [
        ("test message", ED25519_TEST_MESSAGE, &ED25519_SIGNATURE),
        (
            "empty message",
            ED25519_EMPTY_MESSAGE,
            &ED25519_EMPTY_MESSAGE_SIGNATURE,
        ),
        (
            "binary message",
            ED25519_BINARY_MESSAGE,
            &ED25519_BINARY_MESSAGE_SIGNATURE,
        ),
        (
            "single byte message",
            ED25519_SINGLE_BYTE_MESSAGE,
            &ED25519_SINGLE_BYTE_SIGNATURE,
        ),
        (
            "unicode message",
            UNICODE_MESSAGE.as_bytes(),
            &ED25519_UNICODE_SIGNATURE,
        ),
        (
            "1 KiB message",
            &long_message,
            &ED25519_1KB_MESSAGE_SIGNATURE,
        ),
    ];

    for (what, message, signature) in vectors {
        assert_replays(&ED25519_PUBLIC_KEY, message, signature, what);
    }
}

#[test]
#[mantra_macros::req_test("defra.signature.ed25519_strict")]
fn a_stored_go_signature_block_verifies_strictly() {
    let block = hex::decode(MERKLE_TEST_BLOCK_CBOR).unwrap();
    let stored: defra_core::Signature =
        serde_ipld_dagcbor::from_slice(&hex::decode(ED25519_SIG_BLOCK_CBOR).unwrap()).unwrap();

    // The signature block names its signer by the hex of the public key.
    let identity = hex::decode(&stored.header.identity).unwrap();
    assert_eq!(identity, ED25519_PUBLIC_KEY);

    assert_replays(&identity, &block, &stored.value, "signature block");
}
