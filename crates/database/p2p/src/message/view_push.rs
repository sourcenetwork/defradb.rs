//! A view version pushed to a replicator or broadcast on the view's topic
//! (`defra.view.sync.push`, `proofs/lean/ViewSyncMessages.lean`'s `ViewPush`
//! and `mkPush`), and the receiver's reply to a direct push.
//!
//! Each is a DAG-CBOR map whose fields are declared in DAG-CBOR's canonical
//! key order, with the signer's three fields
//! ([`SignedMessage`](super::SignedMessage)). The push's keys are
//! `ViewSyncMessages`' `pushKeys`.

use serde::{Deserialize, Serialize};
use serde_bytes::ByteBuf;

use super::bounded::at_most;
use super::signed::signed_fields;
use super::view::ViewRef;

/// The most item bytes a push carries inline: a version whose items total
/// more is pushed with its header alone (`defra.view.sync.push.large_version`).
pub const VIEW_PUSH_INLINE_BUDGET: usize = 1024 * 1024;

/// The most view items a push, or a page of a large version, is read to hold
/// (`defra.view.sync.messages_limited`): either carries 1 MiB of them or one
/// larger item, and an item names two CIDs, so none is under 100 bytes
/// (`ViewSyncMessages`' `mkPush_few` and `page_few`).
pub const MAX_VIEW_ITEMS: usize = VIEW_PUSH_INLINE_BUDGET / 100;

/// The topic a view's broadcasts go on, named by its collection ID, which
/// stays the same across the view's definitions (`defra.view.sync.push.topic`).
pub fn view_topic(collection_id: &str) -> String {
    format!("view/v1/{collection_id}")
}

/// One version of a view's group, pushed (`ViewSyncMessages.ViewPush`).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ViewPush {
    /// The view and the definition the version is of.
    #[serde(rename = "view")]
    pub view: ViewRef,
    /// The view items' bytes in output-index order; empty when deferred.
    #[serde(rename = "items", deserialize_with = "at_most::<_, _, MAX_VIEW_ITEMS>")]
    pub items: Vec<ByteBuf>,
    #[serde(rename = "Pubkey", with = "serde_bytes")]
    pub pubkey: Vec<u8>,
    /// The group header's bytes.
    #[serde(rename = "header", with = "serde_bytes")]
    pub header: Vec<u8>,
    #[serde(rename = "SenderID")]
    pub sender_id: String,
    /// Whether the items were left out because they pass the inline budget.
    #[serde(rename = "deferred")]
    pub deferred: bool,
    #[serde(rename = "Signature", with = "serde_bytes")]
    pub signature: Vec<u8>,
}

impl ViewPush {
    /// The unsigned push of the version whose header is `header` and whose
    /// items are `items`, in output-index order: every item when their total
    /// is within `budget`, none and `deferred` otherwise (`mkPush`).
    pub fn of_version(view: ViewRef, header: Vec<u8>, items: Vec<Vec<u8>>, budget: usize) -> Self {
        let total: usize = items.iter().map(Vec::len).sum();
        let deferred = total > budget;
        let items = if deferred {
            Vec::new()
        } else {
            items.into_iter().map(ByteBuf::from).collect()
        };
        Self {
            view,
            items,
            pubkey: Vec::new(),
            header,
            sender_id: String::new(),
            deferred,
            signature: Vec::new(),
        }
    }

    /// The same version with its header alone, deferred.
    pub fn header_only(&self) -> Self {
        Self {
            items: Vec::new(),
            deferred: true,
            pubkey: Vec::new(),
            sender_id: String::new(),
            signature: Vec::new(),
            ..self.clone()
        }
    }
}

signed_fields!(ViewPush);

/// The receiver's reply to a direct push: `refusal` names why it will never
/// take the version (`defra.view.sync.push.refusal`), and is null when it
/// took it.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ViewPushReply {
    #[serde(rename = "Pubkey", with = "serde_bytes")]
    pub pubkey: Vec<u8>,
    #[serde(rename = "refusal")]
    pub refusal: Option<String>,
    #[serde(rename = "SenderID")]
    pub sender_id: String,
    #[serde(rename = "Signature", with = "serde_bytes")]
    pub signature: Vec<u8>,
}

impl ViewPushReply {
    /// An unsigned reply: taken when `refusal` is `None`.
    pub fn new(refusal: Option<String>) -> Self {
        Self {
            refusal,
            ..Self::default()
        }
    }
}

signed_fields!(ViewPushReply);

#[cfg(test)]
mod tests {
    use cid::Cid;
    use ipld_core::ipld::Ipld;
    use multihash_codetable::{Code, MultihashDigest};

    use super::*;
    use crate::message::signed::{decode_signed, encode_signed, SignedMessage};

    fn view() -> ViewRef {
        ViewRef {
            collection: "bafy-collection".into(),
            definition: Cid::new_v1(0x71, Code::Sha2_256.digest(&[1])),
        }
    }

    fn keys(bytes: &[u8]) -> Vec<String> {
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
    #[mantra_macros::req_test("defra.view.sync.messages_limited")]
    fn a_push_is_read_up_to_the_most_items_it_can_carry() {
        let listing = |items: usize| {
            let push = ViewPush::of_version(view(), vec![1], vec![Vec::new(); items], 0);
            decode_signed::<ViewPush>(&encode_signed(&push).unwrap())
        };
        assert_eq!(listing(MAX_VIEW_ITEMS).unwrap().items.len(), MAX_VIEW_ITEMS);
        let error = listing(MAX_VIEW_ITEMS + 1).unwrap_err().to_string();
        assert!(
            error.contains("a list of more than 10485 entries"),
            "{error}"
        );
    }

    #[test]
    #[mantra_macros::req_test("defra.view.sync.messages_signed")]
    fn the_push_has_the_models_keys_in_canonical_order_and_reads_back() {
        let mut push = ViewPush::of_version(view(), vec![1, 2], vec![vec![3], vec![4]], 8);
        push.set_signer("peer".into(), vec![5], vec![6]);
        let bytes = encode_signed(&push).unwrap();
        assert_eq!(
            keys(&bytes),
            [
                "view",
                "items",
                "Pubkey",
                "header",
                "SenderID",
                "deferred",
                "Signature"
            ]
        );
        assert_eq!(decode_signed::<ViewPush>(&bytes).unwrap(), push);
    }

    #[test]
    #[mantra_macros::req_test("defra.view.sync.push.large_version")]
    fn a_push_carries_every_item_within_the_budget_and_none_past_it() {
        let items = vec![vec![0; 3], vec![0; 4]];
        let inline = ViewPush::of_version(view(), vec![1], items.clone(), 7);
        assert!(!inline.deferred);
        assert_eq!(inline.items.len(), 2);
        let deferred = ViewPush::of_version(view(), vec![1], items, 6);
        assert!(deferred.deferred);
        assert!(deferred.items.is_empty());
        assert_eq!(inline.header_only().items, deferred.items);
        assert!(inline.header_only().deferred);
    }

    #[test]
    fn the_reply_reads_back_taken_or_refused() {
        for refusal in [None, Some("ViewMaintainedHere".to_owned())] {
            let mut reply = ViewPushReply::new(refusal);
            reply.set_signer("peer".into(), vec![5], vec![6]);
            let bytes = encode_signed(&reply).unwrap();
            assert_eq!(keys(&bytes), ["Pubkey", "refusal", "SenderID", "Signature"]);
            assert_eq!(decode_signed::<ViewPushReply>(&bytes).unwrap(), reply);
        }
    }
}
