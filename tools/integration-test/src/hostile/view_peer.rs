//! Peers that take part in a view's sync as no defra node does: one serves a
//! forged version whose history is junk, one holds the first push it gets,
//! and one keeps a pull open.

use std::collections::BTreeSet;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;

use async_trait::async_trait;
use cid::Cid;
use defra_core::block::generate_cid_from_bytes;
use defra_core::view_block::{GroupHeader, GroupingId, ViewItem};
use defra_p2p_adapter::view_pull::{view_pull_protocol, ViewPullExchange};
use defra_p2p_adapter::view_push::view_push_protocol;
use defra_pinc::prolly_pull::{node_cid, NodeSource, Pull, PullHandler, TreeSource};
use defra_pinc::{verify_signed, InboundStream, MessageSigner, PeerSeeds, StreamHandler};
use p2p::message::{
    decode_signed, encode_signed, ViewPullAnswer, ViewPullRequest, ViewPush, ViewPushReply, ViewRef,
};
use p2p::transport::PeerId;
use prolly::tree::DEFAULT_TARGET;
use prolly::{Hash, MemStore, Tree};
use regolith::sync::Event;
use views::tree::tree_key;

use super::peer::HostilePeer;

/// The bytes of each junk block a forged history serves: the most a pull's
/// reply may carry for one block, less room for its envelope.
const JUNK_BLOCK_BYTES: usize = 15 << 20;

/// One view item a node serves, with its header.
#[derive(Clone, Debug)]
pub struct Served {
    pub definition: Cid,
    pub grouping_id: GroupingId,
    pub index: u32,
    pub item_cid: Cid,
    pub item: ViewItem,
    pub header: GroupHeader,
}

/// A version that would follow a served one, but whose parents name blocks
/// that do not exist: the peer sends junk for each.
struct Forged {
    answer: ViewPullAnswer,
    nodes: MemStore,
    header: (Cid, Vec<u8>),
    item: (Cid, Vec<u8>),
    ancestors: BTreeSet<Vec<u8>>,
    junk_sent: Arc<AtomicUsize>,
}

impl Forged {
    async fn new(served: &Served, ancestors: usize, junk_sent: Arc<AtomicUsize>) -> Self {
        let parents: Vec<Cid> = (0..ancestors)
            .map(|n| generate_cid_from_bytes(format!("ancestor {n}").as_bytes()).expect("a CID"))
            .collect();
        let header = GroupHeader {
            priority: served.header.priority + 10,
            parents: parents.clone(),
            ..served.header.clone()
        };
        let (header_bytes, header_cid) = header.encode_with_cid().expect("the header encodes");
        let item = ViewItem {
            group: header_cid,
            ..served.item.clone()
        };
        let (item_bytes, item_cid) = item.encode_with_cid().expect("the item encodes");
        let mut nodes = MemStore::new();
        let entry = (
            tree_key(&served.grouping_id, served.index).to_vec(),
            item_cid.to_bytes(),
        );
        let tree = Tree::build(&mut nodes, DEFAULT_TARGET, [entry])
            .await
            .expect("the tree builds");
        Self {
            answer: ViewPullAnswer::serving(
                tree.root().as_ref().map(node_cid),
                served.definition,
                1,
            ),
            nodes,
            header: (header_cid, header_bytes),
            item: (item_cid, item_bytes),
            ancestors: parents.iter().map(Cid::to_bytes).collect(),
            junk_sent,
        }
    }
}

/// Answers every view pull with the forged version.
struct ForgedSource(Arc<Forged>);

/// The blocks of the forged version, on one stream.
struct ForgedNodes(Arc<Forged>);

#[async_trait]
impl TreeSource for ForgedSource {
    type Exchange = ViewPullExchange;
    type Nodes = ForgedNodes;

    async fn answer(
        &self,
        _peer: &PeerId,
        _request: &ViewPullRequest,
    ) -> defra_pinc::Result<(ViewPullAnswer, Option<ForgedNodes>)> {
        Ok((
            self.0.answer.clone(),
            Some(ForgedNodes(Arc::clone(&self.0))),
        ))
    }
}

#[async_trait]
impl NodeSource for ForgedNodes {
    async fn node(&mut self, hash: &Hash) -> defra_pinc::Result<Option<Vec<u8>>> {
        let node = prolly::Store::get(&self.0.nodes, hash).await?;
        Ok(node.map(|node| node.encode()))
    }

    async fn block(&mut self, cid: &Cid) -> defra_pinc::Result<Option<Vec<u8>>> {
        if *cid == self.0.header.0 {
            return Ok(Some(self.0.header.1.clone()));
        }
        if *cid == self.0.item.0 {
            return Ok(Some(self.0.item.1.clone()));
        }
        Ok(self.0.ancestors.contains(&cid.to_bytes()).then(|| {
            self.0
                .junk_sent
                .fetch_add(JUNK_BLOCK_BYTES, Ordering::Relaxed);
            vec![0; JUNK_BLOCK_BYTES]
        }))
    }

    /// One block a page, so a block counts as sent only when it goes out.
    async fn page(
        &mut self,
        cids: &[Cid],
        _budget: usize,
    ) -> defra_pinc::Result<Vec<(Cid, Vec<u8>)>> {
        let Some(cid) = cids.first() else {
            return Ok(Vec::new());
        };
        let found = match defra_pinc::prolly_pull::node_hash(cid) {
            Some(hash) => self.node(&hash).await?,
            None => self.block(cid).await?,
        };
        Ok(found.map(|bytes| (*cid, bytes)).into_iter().collect())
    }
}

/// A peer serving a forged version with a junk history.
pub struct ForgingPeer {
    _peer: HostilePeer,
    junk_sent: Arc<AtomicUsize>,
}

impl ForgingPeer {
    /// Connects to the node at `p2p_addrs` and offers it a version of
    /// `served`'s group that names `ancestors` parents, each junk.
    pub async fn dial(p2p_addrs: &[String], served: &Served, ancestors: usize) -> Self {
        let seeds = PeerSeeds::generate().expect("seeds");
        let signer = MessageSigner::from_seeds(&seeds).expect("a signer");
        let junk_sent = Arc::new(AtomicUsize::new(0));
        let forged = Arc::new(Forged::new(served, ancestors, Arc::clone(&junk_sent)).await);
        let handler = PullHandler::new(ForgedSource(forged), signer);
        let peer = HostilePeer::dial_serving(
            p2p_addrs,
            seeds,
            vec![(view_pull_protocol(), Arc::new(handler))],
        )
        .await;
        Self {
            _peer: peer,
            junk_sent,
        }
    }

    /// The bytes of junk history the node took.
    pub fn junk_sent(&self) -> usize {
        self.junk_sent.load(Ordering::Relaxed)
    }
}

/// Takes view pushes, answering none until it is released.
struct HoldingHandler {
    signer: MessageSigner,
    received: Arc<AtomicUsize>,
    release: Arc<Event>,
}

#[async_trait]
impl StreamHandler for HoldingHandler {
    async fn handle(&self, stream: &mut InboundStream) {
        let bytes = stream.request.release();
        let mut push: ViewPush = decode_signed(&bytes).expect("a push decodes");
        verify_signed(&stream.peer, &mut push).expect("a push is signed");
        self.received.fetch_add(1, Ordering::AcqRel);
        self.release.wait().await;
        let mut reply = ViewPushReply::new(None);
        self.signer.sign(&mut reply).expect("the reply signs");
        let bytes = encode_signed(&reply).expect("the reply encodes");
        let _ = stream.send.write_all(&bytes).await;
        let _ = stream.send.finish().await;
    }
}

/// A peer that holds the view pushes it gets unanswered until released.
pub struct HoldingPeer {
    peer: HostilePeer,
    received: Arc<AtomicUsize>,
    release: Arc<Event>,
}

impl HoldingPeer {
    pub async fn dial(p2p_addrs: &[String]) -> Self {
        let seeds = PeerSeeds::generate().expect("seeds");
        let received = Arc::new(AtomicUsize::new(0));
        let release = Arc::new(Event::new());
        let handler = HoldingHandler {
            signer: MessageSigner::from_seeds(&seeds).expect("a signer"),
            received: Arc::clone(&received),
            release: Arc::clone(&release),
        };
        let peer = HostilePeer::dial_serving(
            p2p_addrs,
            seeds,
            vec![(view_push_protocol(), Arc::new(handler))],
        )
        .await;
        Self {
            peer,
            received,
            release,
        }
    }

    /// The addresses a node replicates to this peer at.
    pub async fn addresses(&self) -> Vec<String> {
        self.peer.addresses().await
    }

    /// How many pushes reached the peer.
    pub fn received(&self) -> usize {
        self.received.load(Ordering::Acquire)
    }

    /// Answers the held pushes, and each later one at once.
    pub fn release(&self) {
        self.release.set();
    }
}

/// A pull of a view a peer keeps open.
pub struct OpenPull {
    _peer: HostilePeer,
    pull: Pull,
}

impl OpenPull {
    /// Connects to the node at `p2p_addrs` and opens a pull of `view`,
    /// which the node answers with a tree.
    pub async fn open(p2p_addrs: &[String], view: ViewRef) -> Self {
        let seeds = PeerSeeds::generate().expect("seeds");
        let signer = MessageSigner::from_seeds(&seeds).expect("a signer");
        let peer = HostilePeer::dial_serving(p2p_addrs, seeds, Vec::new()).await;
        let (answer, pull) = Pull::open::<ViewPullExchange>(
            peer.transport(),
            peer.target(),
            Vec::new(),
            &view_pull_protocol(),
            &signer,
            ViewPullRequest::new(view),
        )
        .await
        .expect("the node answers the pull");
        assert!(answer.served().is_some(), "the node serves the view");
        Self { _peer: peer, pull }
    }

    /// How many of the blocks `cids` the node sends on the open pull; a
    /// pull the node ends sends none.
    pub async fn read(&mut self, cids: Vec<Cid>) -> usize {
        self.pull
            .fetch_blocks(cids)
            .await
            .map_or(0, |blocks| blocks.len())
    }
}
