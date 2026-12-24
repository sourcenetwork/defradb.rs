//! The prolly tree pull's messages: a root request and its answer, and a
//! request for nodes by CID and its reply, a page of them.
//!
//! Each is a DAG-CBOR map whose fields are declared in DAG-CBOR's canonical
//! key order (shorter keys first, then bytewise), so its bytes are its
//! canonical form, and each carries the signer's three fields
//! ([`SignedMessage`]). A node is named by the CID of its encoding: CIDv1, raw
//! codec, SHA-256, as the prolly-node store names it.

use cid::Cid;
use serde::{Deserialize, Serialize};
use serde_bytes::ByteBuf;

use super::signed::SignedMessage;

/// Implements [`SignedMessage`] over a message's `sender_id`, `pubkey` and
/// `signature` fields.
macro_rules! signed_fields {
    ($message:ty) => {
        impl SignedMessage for $message {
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

/// Asks for the root of the tree `tree` names, an opaque selector the
/// responder's tree source reads.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProllyRootRequest {
    #[serde(rename = "tree", with = "serde_bytes")]
    pub tree: Vec<u8>,
    #[serde(rename = "Pubkey", with = "serde_bytes")]
    pub pubkey: Vec<u8>,
    #[serde(rename = "SenderID")]
    pub sender_id: String,
    #[serde(
        rename = "Signature",
        with = "serde_bytes",
        default,
        skip_serializing_if = "Vec::is_empty"
    )]
    pub signature: Vec<u8>,
}

impl ProllyRootRequest {
    /// An unsigned request for `tree`.
    pub fn new(tree: Vec<u8>) -> Self {
        Self {
            tree,
            ..Self::default()
        }
    }
}

signed_fields!(ProllyRootRequest);

/// The answer to a root request: the root of the tree the responder serves
/// for it, null for an empty tree, and whether it serves one at all.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProllyRootAnswer {
    #[serde(rename = "root")]
    pub root: Option<Cid>,
    #[serde(rename = "Pubkey", with = "serde_bytes")]
    pub pubkey: Vec<u8>,
    #[serde(rename = "served")]
    pub served: bool,
    #[serde(rename = "SenderID")]
    pub sender_id: String,
    #[serde(
        rename = "Signature",
        with = "serde_bytes",
        default,
        skip_serializing_if = "Vec::is_empty"
    )]
    pub signature: Vec<u8>,
}

impl ProllyRootAnswer {
    /// An unsigned answer serving the tree under `root`.
    pub fn serving(root: Option<Cid>) -> Self {
        Self {
            root,
            served: true,
            ..Self::default()
        }
    }

    /// An unsigned answer serving no tree.
    pub fn none() -> Self {
        Self::default()
    }
}

signed_fields!(ProllyRootAnswer);

/// Asks for the nodes `nodes` names, in that order.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProllyNodeRequest {
    #[serde(rename = "nodes")]
    pub nodes: Vec<Cid>,
    #[serde(rename = "Pubkey", with = "serde_bytes")]
    pub pubkey: Vec<u8>,
    #[serde(rename = "SenderID")]
    pub sender_id: String,
    #[serde(
        rename = "Signature",
        with = "serde_bytes",
        default,
        skip_serializing_if = "Vec::is_empty"
    )]
    pub signature: Vec<u8>,
}

impl ProllyNodeRequest {
    /// An unsigned request for `nodes`.
    pub fn new(nodes: Vec<Cid>) -> Self {
        Self {
            nodes,
            ..Self::default()
        }
    }
}

signed_fields!(ProllyNodeRequest);

/// A page of the nodes a request asked for: a run of them from the front of
/// its list, in its order, each as its CID and its encoding. Empty when the
/// responder does not hold the first node asked for.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProllyNodeReply {
    #[serde(rename = "nodes")]
    pub nodes: Vec<(Cid, ByteBuf)>,
    #[serde(rename = "Pubkey", with = "serde_bytes")]
    pub pubkey: Vec<u8>,
    #[serde(rename = "SenderID")]
    pub sender_id: String,
    #[serde(
        rename = "Signature",
        with = "serde_bytes",
        default,
        skip_serializing_if = "Vec::is_empty"
    )]
    pub signature: Vec<u8>,
}

impl ProllyNodeReply {
    /// An unsigned reply carrying `nodes`.
    pub fn new(nodes: Vec<(Cid, ByteBuf)>) -> Self {
        Self {
            nodes,
            ..Self::default()
        }
    }
}

signed_fields!(ProllyNodeReply);

#[cfg(test)]
mod tests {
    use ipld_core::ipld::Ipld;
    use multihash_codetable::{Code, MultihashDigest};

    use super::*;
    use crate::message::signed::{decode_signed, encode_signed, signing_bytes};

    fn cid(seed: u8) -> Cid {
        Cid::new_v1(0x55, Code::Sha2_256.digest(&[seed]))
    }

    fn signed<M>(mut message: M) -> M
    where
        M: SignedMessage,
    {
        message.set_signer("peer".into(), vec![1, 2], vec![3, 4]);
        message
    }

    /// The message's keys, after checking its bytes are DAG-CBOR's canonical
    /// form: re-encoding them as a generic value, whose maps the encoder
    /// sorts canonically, gives the same bytes.
    fn canonical_keys(bytes: &[u8]) -> Vec<String> {
        let value: Ipld = serde_ipld_dagcbor::from_slice(bytes).unwrap();
        assert_eq!(serde_ipld_dagcbor::to_vec(&value).unwrap(), bytes);
        let Ipld::Map(map) = value else {
            panic!("not a map")
        };
        let mut keys: Vec<String> = map.into_keys().collect();
        keys.sort_by(|a, b| (a.len(), a.as_bytes()).cmp(&(b.len(), b.as_bytes())));
        keys
    }

    #[test]
    fn every_message_reads_back_with_its_keys_in_canonical_order() {
        let request = signed(ProllyRootRequest::new(vec![9]));
        let answer = signed(ProllyRootAnswer::serving(Some(cid(1))));
        let none = signed(ProllyRootAnswer::none());
        let nodes = signed(ProllyNodeRequest::new(vec![cid(1), cid(2)]));
        let reply = signed(ProllyNodeReply::new(vec![(
            cid(1),
            ByteBuf::from(vec![7, 7]),
        )]));
        let check = |bytes: Vec<u8>, expected: &[&str]| {
            assert_eq!(canonical_keys(&bytes), expected);
        };
        let signer = ["Pubkey", "SenderID", "Signature"];
        check(
            encode_signed(&request).unwrap(),
            &["tree", "Pubkey", "SenderID", "Signature"],
        );
        check(
            encode_signed(&answer).unwrap(),
            &["root", "Pubkey", "served", "SenderID", "Signature"],
        );
        check(
            encode_signed(&nodes).unwrap(),
            &["nodes", signer[0], signer[1], signer[2]],
        );
        check(
            encode_signed(&reply).unwrap(),
            &["nodes", signer[0], signer[1], signer[2]],
        );
        assert_eq!(
            decode_signed::<ProllyRootRequest>(&encode_signed(&request).unwrap()).unwrap(),
            request
        );
        assert_eq!(
            decode_signed::<ProllyRootAnswer>(&encode_signed(&answer).unwrap()).unwrap(),
            answer
        );
        assert_eq!(
            decode_signed::<ProllyRootAnswer>(&encode_signed(&none).unwrap()).unwrap(),
            none
        );
        assert_eq!(
            decode_signed::<ProllyNodeRequest>(&encode_signed(&nodes).unwrap()).unwrap(),
            nodes
        );
        assert_eq!(
            decode_signed::<ProllyNodeReply>(&encode_signed(&reply).unwrap()).unwrap(),
            reply
        );
    }

    #[test]
    fn cids_are_written_as_tag_42() {
        let bytes = encode_signed(&signed(ProllyNodeRequest::new(vec![cid(1)]))).unwrap();
        // Tag 42 is written as 0xd8 0x2a.
        assert!(bytes.windows(2).any(|pair| pair == [0xd8, 0x2a]));
    }

    #[test]
    #[mantra_macros::req_test("defra.view.sync.messages_signed")]
    fn the_signed_bytes_are_the_message_without_its_signature_key() {
        let mut message = signed(ProllyNodeRequest::new(vec![cid(1)]));
        let covered = signing_bytes(&mut message).unwrap();
        assert_eq!(message.signature(), [3, 4]);
        assert_eq!(canonical_keys(&covered), ["nodes", "Pubkey", "SenderID"]);
        let mut empty = message.clone();
        empty.replace_signature(Vec::new());
        assert_eq!(covered, encode_signed(&empty).unwrap());
        assert_ne!(covered, encode_signed(&message).unwrap());
    }

    #[test]
    #[mantra_macros::req_test("defra.view.sync.messages_signed")]
    fn a_message_without_its_signature_key_reads_back_unsigned() {
        let mut message = signed(ProllyRootRequest::new(vec![1]));
        let unsigned = signing_bytes(&mut message).unwrap();
        let read = decode_signed::<ProllyRootRequest>(&unsigned).unwrap();
        assert!(read.signature().is_empty());
    }

    #[test]
    fn trailing_bytes_are_refused() {
        let mut bytes = encode_signed(&signed(ProllyRootRequest::new(vec![1]))).unwrap();
        bytes.push(0);
        assert!(decode_signed::<ProllyRootRequest>(&bytes).is_err());
    }
}
