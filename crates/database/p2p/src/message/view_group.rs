//! The deferred group fetch (`proofs/lean/ViewSyncMessages.lean`'s
//! `GroupRequest` and `GroupReply`): a receiver of a version pushed with its
//! header alone asks a peer for the group's items a page at a time, and the
//! peer answers with the header CID its position keys serve for the group
//! now, the items from the asked index on, and the index to ask from next;
//! or, from a node that does not serve the group, `header` null alone.
//!
//! Each is a DAG-CBOR map whose fields are declared in DAG-CBOR's canonical
//! key order, with the signer's three fields
//! ([`SignedMessage`](super::SignedMessage)). The keys are
//! `ViewSyncMessages`' `requestKeys`, `replyKeys` and `notServedKeys`.

use cid::Cid;
use serde::{Deserialize, Deserializer, Serialize};
use serde_bytes::ByteBuf;

use super::bounded::at_most;
use super::signed::signed_fields;
use super::view::ViewRef;
use super::view_push::MAX_VIEW_ITEMS;

/// Asks for a group's items from output index `from` on.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ViewGroupRequest {
    /// The output index to start at.
    #[serde(rename = "from")]
    pub from: u64,
    /// The view, with the pushed version's definition.
    #[serde(rename = "view")]
    pub view: ViewRef,
    /// The group's grouping ID: 32 bytes.
    #[serde(rename = "group", with = "serde_bytes")]
    pub group: Vec<u8>,
    #[serde(rename = "Pubkey", with = "serde_bytes")]
    pub pubkey: Vec<u8>,
    /// The pushed header's CID.
    #[serde(rename = "header")]
    pub header: Cid,
    #[serde(rename = "SenderID")]
    pub sender_id: String,
    #[serde(rename = "Signature", with = "serde_bytes")]
    pub signature: Vec<u8>,
}

impl ViewGroupRequest {
    /// An unsigned request for the items of the group `group` of `view`
    /// from `from` on, for the pushed version `header`.
    pub fn new(view: ViewRef, group: Vec<u8>, header: Cid, from: u64) -> Self {
        Self {
            from,
            view,
            group,
            pubkey: Vec::new(),
            header,
            sender_id: String::new(),
            signature: Vec::new(),
        }
    }
}

signed_fields!(ViewGroupRequest);

/// The answer to a group request (`ViewSyncMessages.GroupReply`).
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ViewGroupReply {
    /// The index to ask from next, null at the end; absent when the
    /// responder does not serve the group.
    #[serde(
        rename = "next",
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "present"
    )]
    pub next: Option<Option<u64>>,
    /// Item CIDs and their blocks, in index order; absent when the responder
    /// does not serve the group.
    #[serde(
        rename = "items",
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "some_items"
    )]
    pub items: Option<Vec<(Cid, ByteBuf)>>,
    #[serde(rename = "Pubkey", with = "serde_bytes")]
    pub pubkey: Vec<u8>,
    /// The header CID the responder's position keys serve for the group
    /// now; null when it does not serve the group.
    #[serde(rename = "header")]
    pub header: Option<Cid>,
    #[serde(rename = "SenderID")]
    pub sender_id: String,
    #[serde(rename = "Signature", with = "serde_bytes")]
    pub signature: Vec<u8>,
}

/// One page of a group's items, as a reply from a node that serves the
/// group carries it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ViewGroupPage {
    /// The header CID the responder serves for the group now.
    pub header: Cid,
    /// Item CIDs and their blocks, in index order.
    pub items: Vec<(Cid, Vec<u8>)>,
    /// The index to ask from next, `None` at the end.
    pub next: Option<u64>,
}

impl ViewGroupReply {
    /// An unsigned reply carrying `page`.
    pub fn page(page: ViewGroupPage) -> Self {
        Self {
            next: Some(page.next),
            items: Some(
                page.items
                    .into_iter()
                    .map(|(cid, bytes)| (cid, ByteBuf::from(bytes)))
                    .collect(),
            ),
            header: Some(page.header),
            ..Self::default()
        }
    }

    /// An unsigned reply saying the responder does not serve the group.
    pub fn not_served() -> Self {
        Self::default()
    }

    /// The page it carries: `None` when the responder does not serve the
    /// group, or the reply is not one of the two forms a reply takes, which
    /// is taken as not serving it.
    pub fn into_page(self) -> Option<ViewGroupPage> {
        match (self.header, self.items, self.next) {
            (Some(header), Some(items), Some(next)) => Some(ViewGroupPage {
                header,
                items: items
                    .into_iter()
                    .map(|(cid, bytes)| (cid, bytes.into_vec()))
                    .collect(),
                next,
            }),
            _ => None,
        }
    }
}

signed_fields!(ViewGroupReply);

/// Reads a field that may be null as present: null is `Some(None)`, and only
/// an absent field is `None`.
fn present<'de, D>(deserializer: D) -> Result<Option<Option<u64>>, D::Error>
where
    D: Deserializer<'de>,
{
    Option::<u64>::deserialize(deserializer).map(Some)
}

/// Reads the items a reply lists, no more than one can carry.
fn some_items<'de, D>(deserializer: D) -> Result<Option<Vec<(Cid, ByteBuf)>>, D::Error>
where
    D: Deserializer<'de>,
{
    at_most::<_, _, MAX_VIEW_ITEMS>(deserializer).map(Some)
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
    #[mantra_macros::req_test("defra.view.sync.messages_limited")]
    fn a_page_is_read_up_to_the_most_items_it_can_carry() {
        let listing = |items: usize| {
            let page = ViewGroupPage {
                header: cid(0x71, 1),
                items: vec![(cid(0x71, 2), Vec::new()); items],
                next: None,
            };
            decode_signed::<ViewGroupReply>(&encode_signed(&ViewGroupReply::page(page)).unwrap())
        };
        assert!(listing(MAX_VIEW_ITEMS).is_ok());
        assert!(listing(MAX_VIEW_ITEMS + 1).is_err());
    }

    #[test]
    #[mantra_macros::req_test("defra.view.sync.messages_signed")]
    fn the_group_request_has_the_models_keys_and_reads_back() {
        let request = signed(ViewGroupRequest::new(
            ViewRef {
                collection: "bafy-collection".into(),
                definition: cid(0x71, 1),
            },
            vec![b'/'; 32],
            cid(0x71, 2),
            7,
        ));
        let bytes = encode_signed(&request).unwrap();
        assert_eq!(
            canonical_keys(&bytes),
            [
                "from",
                "view",
                "group",
                "Pubkey",
                "header",
                "SenderID",
                "Signature"
            ]
        );
        assert_eq!(decode_signed::<ViewGroupRequest>(&bytes).unwrap(), request);
    }

    #[test]
    #[mantra_macros::req_test("defra.view.sync.messages_signed")]
    fn the_group_reply_has_the_models_keys_served_or_not_and_reads_back() {
        for next in [Some(3), None] {
            let reply = signed(ViewGroupReply::page(ViewGroupPage {
                header: cid(0x71, 2),
                items: vec![(cid(0x71, 3), vec![1, 2, 3])],
                next,
            }));
            let bytes = encode_signed(&reply).unwrap();
            assert_eq!(
                canonical_keys(&bytes),
                ["next", "items", "Pubkey", "header", "SenderID", "Signature"]
            );
            let read: ViewGroupReply = decode_signed(&bytes).unwrap();
            assert_eq!(read, reply);
            assert_eq!(read.into_page().unwrap().next, next);
        }
        let none = signed(ViewGroupReply::not_served());
        let bytes = encode_signed(&none).unwrap();
        assert_eq!(
            canonical_keys(&bytes),
            ["Pubkey", "header", "SenderID", "Signature"]
        );
        let read: ViewGroupReply = decode_signed(&bytes).unwrap();
        assert_eq!(read, none);
        assert_eq!(read.into_page(), None);
    }
}
