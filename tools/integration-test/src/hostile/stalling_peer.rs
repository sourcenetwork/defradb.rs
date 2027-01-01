//! Peers that push view versions no defra node would: one announces large
//! versions and never sends them, one lists more items than a version has.

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;

use async_trait::async_trait;
use defra_core::view_block::GroupHeader;
use defra_p2p_adapter::view_push::{view_group_protocol, view_push_protocol};
use defra_pinc::{InboundStream, MessageSigner, PeerSeeds, StreamHandler};
use p2p::message::{decode_signed, encode_signed, ViewPush, ViewPushReply, ViewRef};

use super::peer::HostilePeer;
use super::view_peer::Served;

const MAX_REPLY: usize = 64 * 1024;

/// Counts the group fetches it gets, and answers none.
struct SilentHandler(Arc<AtomicUsize>);

#[async_trait]
impl StreamHandler for SilentHandler {
    async fn handle(&self, _stream: &mut InboundStream) {
        self.0.fetch_add(1, Ordering::AcqRel);
        std::future::pending::<()>().await;
    }
}

/// Sends the node `push`, signed as `signer`, and returns its reply; `None`
/// when the node ends the stream without one.
async fn send_push(
    peer: &HostilePeer,
    signer: &MessageSigner,
    push: &mut ViewPush,
) -> Option<ViewPushReply> {
    signer.sign(push).expect("the push signs");
    let request = encode_signed(push).expect("the push encodes");
    let (mut send, mut recv) = peer
        .transport()
        .open_stream(peer.target(), Vec::new(), &view_push_protocol(), request)
        .await
        .expect("the node takes the stream");
    send.finish().await.expect("the push is sent");
    let reply = recv.read_to_end(MAX_REPLY).await.ok()?;
    decode_signed(&reply).ok()
}

/// Connects to the node at `p2p_addrs` and pushes it a version of the view
/// `served` is of, listing `items` empty items. Returns the node's reply;
/// `None` when it gives none.
pub async fn push_empty_items(
    p2p_addrs: &[String],
    collection: String,
    served: &Served,
    items: usize,
) -> Option<ViewPushReply> {
    let seeds = PeerSeeds::generate().expect("seeds");
    let signer = MessageSigner::from_seeds(&seeds).expect("a signer");
    let peer = HostilePeer::dial_serving(p2p_addrs, seeds, Vec::new()).await;
    let view = ViewRef {
        collection,
        definition: served.definition,
    };
    let header = served.header.encode().expect("the header encodes");
    let mut push = ViewPush::of_version(view, header, vec![Vec::new(); items], 0);
    send_push(&peer, &signer, &mut push).await
}

/// A peer whose pushed versions each keep a fetch waiting.
pub struct StallingPeer {
    _peer: HostilePeer,
    asked: Arc<AtomicUsize>,
}

impl StallingPeer {
    /// Connects to the node at `p2p_addrs` and pushes it the headers of
    /// `versions` versions of the view `served` is of, each of a group of its
    /// own, saying their items are to be fetched.
    pub async fn dial(
        p2p_addrs: &[String],
        collection: String,
        served: &Served,
        versions: usize,
    ) -> Self {
        let seeds = PeerSeeds::generate().expect("seeds");
        let signer = MessageSigner::from_seeds(&seeds).expect("a signer");
        let asked = Arc::new(AtomicUsize::new(0));
        let peer = HostilePeer::dial_serving(
            p2p_addrs,
            seeds,
            vec![(
                view_group_protocol(),
                Arc::new(SilentHandler(Arc::clone(&asked))),
            )],
        )
        .await;
        for version in 0..versions {
            let header = GroupHeader {
                // A document no node holds.
                key: (version as u128).to_be_bytes().to_vec(),
                priority: 1,
                parents: Vec::new(),
                ..served.header.clone()
            };
            let view = ViewRef {
                collection: collection.clone(),
                definition: served.definition,
            };
            let mut push = ViewPush::of_version(
                view,
                header.encode().expect("the header encodes"),
                // Past a budget of nothing, so the items are left out.
                vec![vec![0]],
                0,
            );
            let reply = send_push(&peer, &signer, &mut push).await.expect("a reply");
            assert_eq!(reply.refusal, None, "the node refused a stalled version");
        }
        Self { _peer: peer, asked }
    }

    /// How many fetches the node has asked this peer for.
    pub fn asked(&self) -> usize {
        self.asked.load(Ordering::Acquire)
    }
}
