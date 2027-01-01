//! The prolly tree pull: a stream protocol that compares a peer's prolly tree
//! with the local one and fetches only the nodes of the subtrees that differ.
//!
//! One stream is one pull. The opener's first message asks for a root (its
//! [`RootExchange`] says what the request and the answer carry); the
//! responder answers from its [`TreeSource`] and binds the stream to the tree
//! it answered with. If the roots are equal the opener finishes the stream at
//! once. Otherwise it walks down with [`prolly::RemoteWalk`], asking for the
//! nodes each level needs by CID ([`ProllyNodeRequest`]); the responder
//! answers each request with a page of them, a run from the front of the list
//! within [`NODE_PAGE_BYTES`] ([`ProllyNodeReply`]), and the opener asks again
//! for the rest. Every message on the stream is signed and checked
//! ([`crate::verify_signed`]); one that fails is taken as never received.
//!
//! The protocol knows nothing of what a tree holds: the exchange and the
//! source are the caller's. The pull it carries is modeled in
//! `proofs/tla/ProllySync.tla`, the walk in `proofs/tla/ProllyRemoteWalk.tla`
//! and `proofs/lean/ProllyRemoteWalk.lean`, and the signer's fields in
//! `proofs/lean/ViewSyncMessages.lean`.
//!
//! [`ProllyNodeRequest`]: p2p::message::ProllyNodeRequest
//! [`ProllyNodeReply`]: p2p::message::ProllyNodeReply

mod frame;
mod pull;
mod serve;

use std::time::Duration;

use async_trait::async_trait;
use cid::{multihash::Multihash, Cid};
use p2p::message::{ProllyRootAnswer, ProllyRootRequest, SignedMessage};
use p2p::transport::PeerId;
use prolly::Hash;

use super::services::Priority;
use super::stream_protocols::StreamProtocol;
use super::Result;

pub use pull::{Pull, PullWalk};
pub use serve::PullHandler;

/// The tag of the pull whose root exchange is [`ProllyExchange`].
pub const PROLLY_PULL_TAG: &[u8] = b"/defra/prolly-pull/1";

/// The largest request: the root request, and each node request after it.
pub const MAX_PULL_REQUEST: usize = 64 * 1024;

/// The most nodes one node request may ask for.
pub const MAX_NODES_PER_REQUEST: usize = p2p::message::MAX_PULL_ENTRIES;

/// The node bytes one reply carries at most.
pub const NODE_PAGE_BYTES: usize = 1024 * 1024;

/// The most encoded bytes one item of a pulled tree takes
/// ([`prolly::Item::encoded_len`]). prolly caps no item, so this is the
/// contract of the trees a [`TreeSource`] serves. The one served now, the
/// view-level tree, holds 36-byte keys and, as values, a binary CID (at most
/// 86 bytes for a `cid::Cid`) at a leaf or a 32-byte hash above it: at most
/// 138 bytes an item.
pub const MAX_PULL_ITEM_BYTES: usize = 4 * 1024;

/// The largest node a pull carries. A chunk closes once its items reach
/// [`prolly::MAX_CHUNK_BYTES`], so a node of items within
/// [`MAX_PULL_ITEM_BYTES`] holds under that cap plus one last item, behind
/// its level byte and item count. A responder refuses to send a larger node.
pub const MAX_PULL_NODE_BYTES: usize = 9 + prolly::MAX_CHUNK_BYTES + MAX_PULL_ITEM_BYTES;

const _: () = assert!(MAX_PULL_ITEM_BYTES <= prolly::MAX_CHUNK_BYTES);
const _: () = assert!(MAX_PULL_NODE_BYTES <= NODE_PAGE_BYTES);

/// What a reply carries besides its node bytes: each node's CID and the
/// lengths around it (under 48 bytes a node, so under 48 KiB for
/// [`MAX_NODES_PER_REQUEST`]), and the signer's fields.
const REPLY_ENVELOPE_BYTES: usize = 64 * 1024;

/// The largest reply to a request for tree nodes an opener reads: a page,
/// which every node fits since [`MAX_PULL_NODE_BYTES`] is within
/// [`NODE_PAGE_BYTES`], and its envelope.
pub const MAX_PULL_REPLY: usize = NODE_PAGE_BYTES + REPLY_ENVELOPE_BYTES;

/// The largest block a pull carries beside its tree
/// ([`NodeSource::block`]): the message limit document sync works under,
/// [`MAX_MESSAGE_SIZE`](super::services::MAX_MESSAGE_SIZE). A block that
/// alone passes [`NODE_PAGE_BYTES`] goes in a reply of its own; a responder
/// refuses to send a larger one.
pub const MAX_PULL_BLOCK_BYTES: usize = super::services::MAX_MESSAGE_SIZE;

/// The largest reply to a request for blocks an opener reads: one lone block
/// of at most [`MAX_PULL_BLOCK_BYTES`], or a page within [`NODE_PAGE_BYTES`],
/// and its envelope.
pub const MAX_PULL_BLOCK_REPLY: usize = MAX_PULL_BLOCK_BYTES + REPLY_ENVELOPE_BYTES;

const _: () = assert!(NODE_PAGE_BYTES <= MAX_PULL_BLOCK_BYTES);

/// Refuses an entry a pull never sends: a tree node (a CID [`node_hash`]
/// reads) past [`MAX_PULL_NODE_BYTES`], or a block past
/// [`MAX_PULL_BLOCK_BYTES`].
fn check_entry(cid: &Cid, len: usize) -> Result<()> {
    let (what, cap) = match node_hash(cid) {
        Some(_) => ("prolly tree node", MAX_PULL_NODE_BYTES),
        None => ("block", MAX_PULL_BLOCK_BYTES),
    };
    if len > cap {
        return Err(p2p::Error::Codec(format!(
            "{what} {cid} is {len} bytes; a pull carries one of at most {cap} bytes"
        ))
        .into());
    }
    Ok(())
}

/// How long either side waits for the other's next message.
pub const PULL_MESSAGE_DEADLINE: Duration = Duration::from_secs(30);

/// How long the responder serves one pull, from its request.
pub const PULL_STREAM_DEADLINE: Duration = Duration::from_secs(10 * 60);

/// The multicodec of a node's CID: raw.
const RAW: u64 = 0x55;
/// The multihash code of a node's CID: SHA-256.
const SHA2_256: u64 = 0x12;

/// The stream protocol a pull runs under `tag`.
pub const fn stream_protocol(tag: &'static [u8]) -> StreamProtocol {
    StreamProtocol::new(tag, Priority::Sync, MAX_PULL_REQUEST, PULL_STREAM_DEADLINE)
}

/// What a pull's first message and its answer carry.
pub trait RootExchange: Send + Sync + 'static {
    /// The opener's root request.
    type Request: SignedMessage + Send + Sync + 'static;
    /// The responder's answer.
    type Answer: SignedMessage + Send + Sync + 'static;

    /// The tree an answer offers: `None` when the responder serves none for
    /// the request, `Some(None)` for an empty tree.
    fn offered(answer: &Self::Answer) -> Option<Option<Cid>>;
}

/// The generic root exchange: an opaque tree selector, answered with the
/// tree's root and whether one is served.
pub struct ProllyExchange;

impl RootExchange for ProllyExchange {
    type Request = ProllyRootRequest;
    type Answer = ProllyRootAnswer;

    fn offered(answer: &ProllyRootAnswer) -> Option<Option<Cid>> {
        answer.served.then_some(answer.root)
    }
}

/// Answers root requests, with the nodes of the tree each answer offers.
#[async_trait]
pub trait TreeSource: Send + Sync + 'static {
    /// The messages of the root exchange.
    type Exchange: RootExchange;
    /// The nodes of one offered tree.
    type Nodes: NodeSource;

    /// The answer to `peer`'s root request, unsigned (the handler signs it),
    /// and the nodes of the tree it offers, as that tree stood when answered.
    /// A request the source will not serve gets an answer offering none.
    async fn answer(
        &self,
        peer: &PeerId,
        request: &<Self::Exchange as RootExchange>::Request,
    ) -> Result<(
        <Self::Exchange as RootExchange>::Answer,
        Option<Self::Nodes>,
    )>;
}

/// The nodes of one offered tree, by hash, and any other blocks its pull
/// serves by CID.
#[async_trait]
pub trait NodeSource: Send {
    /// The encoding of the node under `hash`, if the offered tree holds it.
    async fn node(&mut self, hash: &Hash) -> Result<Option<Vec<u8>>>;

    /// The block `cid` names, for a CID that names no node: none unless the
    /// pull's use serves blocks beside its tree.
    async fn block(&mut self, _cid: &Cid) -> Result<Option<Vec<u8>>> {
        Ok(None)
    }

    /// The page answering a request for `cids`: those it holds, from the
    /// front of the list and in its order, while they fit `budget` bytes (the
    /// first one always does). A source that reads its nodes elsewhere reads
    /// a page at once.
    async fn page(&mut self, cids: &[Cid], budget: usize) -> Result<Vec<(Cid, Vec<u8>)>> {
        let mut page = Vec::new();
        let mut bytes = 0;
        for cid in cids {
            let found = match node_hash(cid) {
                Some(hash) => self.node(&hash).await?,
                None => self.block(cid).await?,
            };
            let Some(found) = found else {
                break;
            };
            if !page.is_empty() && bytes + found.len() > budget {
                break;
            }
            bytes += found.len();
            page.push((*cid, found));
        }
        Ok(page)
    }
}

/// The CID naming the node whose encoding hashes to `hash`.
pub fn node_cid(hash: &Hash) -> Cid {
    let digest = Multihash::<64>::wrap(SHA2_256, &hash.0)
        .unwrap_or_else(|_| unreachable!("a 32-byte digest fits a 64-byte multihash"));
    Cid::new_v1(RAW, digest)
}

/// The node hash a CID names, if it names a node the way [`node_cid`] does.
pub fn node_hash(cid: &Cid) -> Option<Hash> {
    if cid.version() != cid::Version::V1 || cid.codec() != RAW || cid.hash().code() != SHA2_256 {
        return None;
    }
    Hash::from_slice(cid.hash().digest()).ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_node_cid_reads_back_as_its_hash() {
        let hash = Hash::of(b"node");
        assert_eq!(node_hash(&node_cid(&hash)), Some(hash));
        let dag = Cid::new_v1(0x71, *node_cid(&hash).hash());
        assert_eq!(node_hash(&dag), None);
    }

    #[test]
    fn the_pull_protocol_is_valid() {
        stream_protocol(PROLLY_PULL_TAG).validate().unwrap();
    }
}
