//! Messages whose signature is required: each is a DAG-CBOR map carrying its
//! sender's peer ID under `SenderID`, its public key under `Pubkey`, and
//! under `Signature` a signature by that key over the message's bytes written
//! without the `Signature` key, left out of the map rather than written with
//! empty bytes, as `PushLogRequest` and `DocSyncRequest` are signed
//! (`proofs/lean/ViewSyncMessages.lean` `Signer`, `preimage`). Each message
//! skips an empty signature when it is written, and reads a missing one as
//! empty.
//!
//! Unlike `PushLogRequest`'s, the signature is never optional: a receiver
//! takes one of these whose `Signature` is missing or empty, or does not
//! verify, as never received (`defra.view.sync.messages_signed`).

use serde::{de::DeserializeOwned, Serialize};

use crate::error::{Error, Result};

/// A message that carries its signer's three fields.
pub trait SignedMessage: Serialize + DeserializeOwned {
    /// The sender's peer ID.
    fn sender_id(&self) -> &str;
    /// The sender's public key.
    fn pubkey(&self) -> &[u8];
    /// The signature; empty, and so left out of the message's bytes, while
    /// the message is being signed or checked.
    fn signature(&self) -> &[u8];
    /// Sets the three fields.
    fn set_signer(&mut self, sender_id: String, pubkey: Vec<u8>, signature: Vec<u8>);
    /// Replaces the signature, returning the one it held.
    fn replace_signature(&mut self, signature: Vec<u8>) -> Vec<u8>;
}

/// The message's DAG-CBOR bytes: CIDs as tag 42, map keys in the order the
/// message declares them, which each message declares canonically.
pub fn encode_signed<M>(message: &M) -> Result<Vec<u8>>
where
    M: SignedMessage,
{
    serde_ipld_dagcbor::to_vec(message).map_err(|error| Error::Codec(error.to_string()))
}

/// Reads a message from its DAG-CBOR bytes, refusing bytes after it.
pub fn decode_signed<M>(bytes: &[u8]) -> Result<M>
where
    M: SignedMessage,
{
    serde_ipld_dagcbor::from_slice(bytes).map_err(|error| Error::Codec(error.to_string()))
}

/// The bytes a signature covers: the message written without its
/// `Signature` key.
pub fn signing_bytes<M>(message: &mut M) -> Result<Vec<u8>>
where
    M: SignedMessage,
{
    let signature = message.replace_signature(Vec::new());
    let bytes = encode_signed(message);
    message.replace_signature(signature);
    bytes
}

/// Implements [`SignedMessage`] over a message's `sender_id`, `pubkey` and
/// `signature` fields.
macro_rules! signed_fields {
    ($message:ty) => {
        impl $crate::message::SignedMessage for $message {
            fn sender_id(&self) -> &str {
                &self.sender_id
            }

            fn pubkey(&self) -> &[u8] {
                &self.pubkey
            }

            fn signature(&self) -> &[u8] {
                &self.signature
            }

            fn set_signer(&mut self, sender_id: String, pubkey: Vec<u8>, signature: Vec<u8>) {
                self.sender_id = sender_id;
                self.pubkey = pubkey;
                self.signature = signature;
            }

            fn replace_signature(&mut self, signature: Vec<u8>) -> Vec<u8> {
                std::mem::replace(&mut self.signature, signature)
            }
        }
    };
}

pub(crate) use signed_fields;
