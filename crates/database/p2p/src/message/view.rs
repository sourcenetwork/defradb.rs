//! The view pull's first messages (`proofs/lean/ViewSyncMessages.lean`): the
//! request naming the view, and the answer naming the definition the
//! responder serves, its view-level tree's root and entry count, or, from a
//! node serving no definition of the view, `view` null alone.
//!
//! Each is a DAG-CBOR map whose fields are declared in DAG-CBOR's canonical
//! key order, CIDs as tag 42, with the signer's three fields
//! ([`SignedMessage`](super::SignedMessage)). The answer's keys are
//! `ViewSyncMessages`' `answerKeys` and `noneKeys`.

use cid::Cid;
use serde::{Deserialize, Deserializer, Serialize};

use super::signed::signed_fields;

/// A view as two nodes name it: its collection ID, and a definition's view
/// CID (`ViewSyncMessages.ViewRef`).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ViewRef {
    #[serde(rename = "collection")]
    pub collection: String,
    #[serde(rename = "definition")]
    pub definition: Cid,
}

/// Asks a peer for the view-level tree of the view `view` names, by its
/// collection; `definition` is the one the asker serves or builds. The
/// responder answers with the definition it serves, whichever it is.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ViewPullRequest {
    #[serde(rename = "view")]
    pub view: ViewRef,
    #[serde(rename = "Pubkey", with = "serde_bytes")]
    pub pubkey: Vec<u8>,
    #[serde(rename = "SenderID")]
    pub sender_id: String,
    #[serde(rename = "Signature", with = "serde_bytes")]
    pub signature: Vec<u8>,
}

impl ViewPullRequest {
    /// An unsigned request for `view`.
    pub fn new(view: ViewRef) -> Self {
        Self {
            view,
            pubkey: Vec::new(),
            sender_id: String::new(),
            signature: Vec::new(),
        }
    }
}

signed_fields!(ViewPullRequest);

/// The answer to a view pull (`ViewSyncMessages.PullAnswer`).
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ViewPullAnswer {
    /// The tree's root node CID, null for an empty tree; absent when the
    /// responder serves no definition.
    #[serde(
        rename = "root",
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "present"
    )]
    pub root: Option<Option<Cid>>,
    /// The view CID of the definition the responder serves; null when it
    /// serves none.
    #[serde(rename = "view")]
    pub view: Option<Cid>,
    /// The tree's entry count; absent when the responder serves none.
    #[serde(rename = "count", default, skip_serializing_if = "Option::is_none")]
    pub count: Option<u64>,
    #[serde(rename = "Pubkey", with = "serde_bytes")]
    pub pubkey: Vec<u8>,
    #[serde(rename = "SenderID")]
    pub sender_id: String,
    #[serde(rename = "Signature", with = "serde_bytes")]
    pub signature: Vec<u8>,
}

/// What a responder that serves a definition says it serves.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ViewServed {
    /// The tree's root node CID, `None` for an empty tree.
    pub root: Option<Cid>,
    /// The definition's view CID.
    pub view: Cid,
    /// The tree's entry count.
    pub count: u64,
}

impl ViewPullAnswer {
    /// An unsigned answer serving the definition `view`, whose tree has root
    /// `root` and `count` entries.
    pub fn serving(root: Option<Cid>, view: Cid, count: u64) -> Self {
        Self {
            root: Some(root),
            view: Some(view),
            count: Some(count),
            ..Self::default()
        }
    }

    /// An unsigned answer serving no definition of the view.
    pub fn none() -> Self {
        Self::default()
    }

    /// What it serves: `None` when it serves no definition, or when it is
    /// not one of the two forms an answer takes, which is taken as serving
    /// none.
    pub fn served(&self) -> Option<ViewServed> {
        match (self.root, self.view, self.count) {
            (Some(root), Some(view), Some(count)) => Some(ViewServed { root, view, count }),
            _ => None,
        }
    }
}

signed_fields!(ViewPullAnswer);

/// Reads a field that may be null as present: null is `Some(None)`, and only
/// an absent field is `None`.
fn present<'de, D>(deserializer: D) -> Result<Option<Option<Cid>>, D::Error>
where
    D: Deserializer<'de>,
{
    Option::<Cid>::deserialize(deserializer).map(Some)
}

#[cfg(test)]
mod tests {
    use ipld_core::ipld::Ipld;
    use multihash_codetable::{Code, MultihashDigest};

    use super::*;
    use crate::message::signed::{decode_signed, encode_signed, SignedMessage};

    fn cid(codec: u64, seed: u8) -> Cid {
        Cid::new_v1(codec, Code::Sha2_256.digest(&[seed]))
    }

    fn signed<M>(mut message: M) -> M
    where
        M: SignedMessage,
    {
        message.set_signer("peer".into(), vec![1, 2], vec![3, 4]);
        message
    }

    /// The keys of `bytes`, after checking they are DAG-CBOR's canonical form.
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
    #[mantra_macros::req_test("defra.view.sync.messages_signed")]
    fn the_answer_has_the_models_keys_in_canonical_order_and_reads_back() {
        let serving = signed(ViewPullAnswer::serving(Some(cid(0x55, 1)), cid(0x71, 2), 7));
        let empty = signed(ViewPullAnswer::serving(None, cid(0x71, 2), 0));
        let none = signed(ViewPullAnswer::none());
        let answer_keys = ["root", "view", "count", "Pubkey", "SenderID", "Signature"];
        for answer in [&serving, &empty] {
            let bytes = encode_signed(answer).unwrap();
            assert_eq!(canonical_keys(&bytes), answer_keys);
            let read: ViewPullAnswer = decode_signed(&bytes).unwrap();
            assert_eq!(&read, answer);
            assert!(read.served().is_some());
        }
        let bytes = encode_signed(&none).unwrap();
        assert_eq!(
            canonical_keys(&bytes),
            ["view", "Pubkey", "SenderID", "Signature"]
        );
        let read: ViewPullAnswer = decode_signed(&bytes).unwrap();
        assert_eq!(read, none);
        assert_eq!(read.served(), None);
        assert_eq!(empty.served().unwrap().root, None);
    }

    #[test]
    fn an_answer_missing_its_count_serves_nothing() {
        let mut answer = ViewPullAnswer::serving(None, cid(0x71, 2), 3);
        answer.count = None;
        assert_eq!(answer.served(), None);
    }

    #[test]
    fn the_request_has_its_keys_in_canonical_order_and_reads_back() {
        let request = signed(ViewPullRequest::new(ViewRef {
            collection: "bafy-collection".into(),
            definition: cid(0x71, 3),
        }));
        let bytes = encode_signed(&request).unwrap();
        assert_eq!(
            canonical_keys(&bytes),
            ["view", "Pubkey", "SenderID", "Signature"]
        );
        let Ipld::Map(map) = serde_ipld_dagcbor::from_slice::<Ipld>(&bytes).unwrap() else {
            panic!("not a map")
        };
        let Some(Ipld::Map(view)) = map.get("view") else {
            panic!("no view")
        };
        let keys: Vec<&String> = view.keys().collect();
        assert_eq!(keys, ["collection", "definition"]);
        assert_eq!(decode_signed::<ViewPullRequest>(&bytes).unwrap(), request);
    }
}
