//! The opener's checks of a node reply: each refusal in `Pull::fetch`,
//! against a responder that misbehaves in exactly that one way, and the
//! reply limit every honest page fits.

use std::num::NonZeroUsize;
use std::sync::Arc;

use async_trait::async_trait;
use cid::Cid;
use p2p::message::{
    decode_signed, encode_signed, ProllyNodeReply, ProllyNodeRequest, ProllyRootAnswer,
    ProllyRootRequest,
};
use prolly::{tree::DEFAULT_TARGET, Hash, Tree};
use serde_bytes::ByteBuf;

use super::{build, protocol, Nodes, TREE};
use crate::prolly_pull::{
    node_cid, node_hash, NodeSource, ProllyExchange, Pull, PullHandler, TreeSource,
    MAX_NODES_PER_REQUEST, MAX_PULL_BLOCK_BYTES, MAX_PULL_BLOCK_REPLY, MAX_PULL_NODE_BYTES,
    MAX_PULL_REPLY, NODE_PAGE_BYTES,
};
use crate::tests::{connect, loopback, run, seeds, TestNode};
use crate::{wire, Error, InboundStream, MessageSigner, PincEndpointConfig, Result, StreamHandler};
use p2p::transport::PeerId;
use rapidhash::{HashMapExt, RapidHashMap};

/// The one way a [`Faulty`] responder breaks its reply.
#[derive(Clone, Copy)]
enum Fault {
    /// An empty page, as if it lacked the first node asked for.
    Empty,
    /// The page, then one node more than was asked for.
    Extra,
    /// The first two nodes swapped.
    Swapped,
    /// A node in place of the first that was never asked for.
    Unasked,
    /// The first node again in place of the second.
    Repeated,
    /// The first node's bytes with one byte added.
    BadBytes,
}

impl Fault {
    fn plant(self, page: &mut Vec<(Cid, ByteBuf)>) {
        match self {
            Fault::Empty => page.clear(),
            Fault::Extra => page.push(page[0].clone()),
            Fault::Swapped => page.swap(0, 1),
            Fault::Unasked => page[0].0 = node_cid(&Hash::of(b"never asked for")),
            Fault::Repeated => page[1] = page[0].clone(),
            Fault::BadBytes => page[0].1.push(0),
        }
    }
}

/// Serves one tree honestly, but for the first reply that answers a request
/// for two nodes or more, where it plants its fault.
struct Faulty {
    signer: MessageSigner,
    root: Hash,
    nodes: Arc<Nodes>,
    fault: Fault,
}

impl Faulty {
    fn page(&self, request: &ProllyNodeRequest) -> Vec<(Cid, ByteBuf)> {
        request
            .nodes
            .iter()
            .map(|cid| {
                let node = &self.nodes.0[&node_hash(cid).unwrap()];
                (*cid, ByteBuf::from(node.encode()))
            })
            .collect()
    }
}

async fn read_frame(stream: &mut InboundStream) -> Option<Vec<u8>> {
    let mut length = [0u8; 4];
    stream.recv.read_exact(&mut length).await.ok()?;
    let mut frame = vec![0u8; u32::from_be_bytes(length) as usize];
    stream.recv.read_exact(&mut frame).await.ok()?;
    Some(frame)
}

#[async_trait]
impl StreamHandler for Faulty {
    async fn handle(&self, stream: &mut InboundStream) {
        stream.request.release();
        let mut answer = ProllyRootAnswer::serving(Some(node_cid(&self.root)));
        self.signer.sign(&mut answer).unwrap();
        let bytes = wire::frame(&encode_signed(&answer).unwrap()).unwrap();
        if stream.send.write_vec(bytes).await.is_err() {
            return;
        }
        let mut planted = false;
        while let Some(frame) = read_frame(stream).await {
            let request: ProllyNodeRequest = decode_signed(&frame).unwrap();
            let mut page = self.page(&request);
            if !planted && page.len() >= 2 {
                self.fault.plant(&mut page);
                planted = true;
            }
            let mut reply = ProllyNodeReply::new(page);
            self.signer.sign(&mut reply).unwrap();
            let bytes = wire::frame(&encode_signed(&reply).unwrap()).unwrap();
            if stream.send.write_vec(bytes).await.is_err() {
                return;
            }
        }
        let _ = stream.send.finish().await;
    }
}

/// Pulls a 2,000-entry tree into an empty one from a responder with `fault`:
/// the error the pull ends with.
async fn pull_from(fault: Fault) -> Error {
    let mut nodes = Nodes::default();
    let tree = build(&mut nodes, None).await;
    let peer_seeds = seeds();
    let faulty = Faulty {
        signer: MessageSigner::from_seeds(&peer_seeds).unwrap(),
        root: tree.root().unwrap(),
        nodes: Arc::new(nodes),
        fault,
    };
    let mut config = PincEndpointConfig::new(peer_seeds, loopback());
    config.max_connections = 8;
    config.stream_protocols = vec![(protocol(), Arc::new(faulty))];
    let server = TestNode::with_config(config).await;
    let opener = TestNode::spawn().await;
    connect(&opener.transport, &server.transport).await;
    let (_, pull) = Pull::open::<ProllyExchange>(
        &opener.transport,
        &server.id,
        Vec::new(),
        &protocol(),
        &opener.transport.message_signer(),
        ProllyRootRequest::new(TREE.to_vec()),
    )
    .await
    .unwrap();
    let store = Nodes::default();
    let local = Tree::empty(DEFAULT_TARGET);
    let mut walk = pull
        .walk(&store, &local, NonZeroUsize::new(8).unwrap())
        .await
        .unwrap();
    let mut out = Vec::new();
    let error = loop {
        match walk.next(&mut out, NonZeroUsize::new(64).unwrap()).await {
            Ok(true) => panic!("a pull from a faulty responder ended whole"),
            Ok(false) => {}
            Err(error) => break error,
        }
    };
    drop(walk);
    opener.shutdown().await;
    server.shutdown().await;
    error
}

/// Asserts `error` is a bad reply, the next peer's to answer, whose reason
/// names `reason`.
fn assert_unanswered(error: &Error, reason: &str) {
    let Error::PullUnanswered {
        reason: given,
        cause,
        ..
    } = error
    else {
        panic!("a bad reply failed the pull with {error:?}, not as unanswered");
    };
    assert!(given.contains(reason), "the reason is {given:?}");
    assert!(cause.is_none(), "the cause is {cause:?}");
}

#[test]
fn an_empty_page_is_a_node_the_peer_lacks() {
    run(async {
        let error = pull_from(Fault::Empty).await;
        assert!(
            matches!(error, Error::PullNodeMissing { .. }),
            "an empty page failed the pull with {error:?}"
        );
    });
}

#[test]
fn a_page_of_more_nodes_than_asked_is_refused() {
    run(async {
        assert_unanswered(&pull_from(Fault::Extra).await, "more nodes than");
    });
}

#[test]
fn a_node_out_of_order_is_refused() {
    run(async {
        assert_unanswered(&pull_from(Fault::Swapped).await, "out of the order");
    });
}

#[test]
fn a_node_never_asked_for_is_refused() {
    run(async {
        assert_unanswered(&pull_from(Fault::Unasked).await, "out of the order");
    });
}

#[test]
fn a_node_sent_twice_is_refused() {
    run(async {
        assert_unanswered(&pull_from(Fault::Repeated).await, "out of the order");
    });
}

#[test]
fn bad_node_bytes_are_refused_like_any_bad_reply() {
    run(async {
        let error = pull_from(Fault::BadBytes).await;
        let Error::PullUnanswered { cause, .. } = &error else {
            panic!("bad node bytes failed the pull with {error:?}, not as unanswered");
        };
        assert!(
            matches!(cause, Some(prolly::Error::BadRemoteNode { .. })),
            "the cause is {cause:?}"
        );
    });
}

/// The bytes of a signed reply carrying `count` nodes of `size` bytes each.
fn reply_bytes(count: usize, size: usize) -> usize {
    let nodes = (0..count)
        .map(|n| {
            let cid = node_cid(&Hash::of(&n.to_be_bytes()));
            (cid, ByteBuf::from(vec![0xa5; size]))
        })
        .collect();
    let mut reply = ProllyNodeReply::new(nodes);
    MessageSigner::from_seeds(&seeds())
        .unwrap()
        .sign(&mut reply)
        .unwrap();
    encode_signed(&reply).unwrap().len()
}

#[test]
fn every_full_page_fits_the_reply_limit() {
    let most = reply_bytes(
        MAX_NODES_PER_REQUEST,
        NODE_PAGE_BYTES / MAX_NODES_PER_REQUEST,
    );
    assert!(most <= MAX_PULL_REPLY, "{most} bytes");
    let largest = NODE_PAGE_BYTES / MAX_PULL_NODE_BYTES;
    let biggest = reply_bytes(largest, MAX_PULL_NODE_BYTES);
    assert!(biggest <= MAX_PULL_REPLY, "{biggest} bytes");
    assert!(reply_bytes(1, MAX_PULL_NODE_BYTES) <= MAX_PULL_REPLY);
}

#[test]
fn a_lone_block_at_the_message_limit_fits_its_reply_limit() {
    assert!(reply_bytes(1, MAX_PULL_BLOCK_BYTES) <= MAX_PULL_BLOCK_REPLY);
}

/// Serves one tree, and blocks beside it by CID.
struct WithBlocks {
    root: Hash,
    nodes: Arc<Nodes>,
    blocks: Arc<RapidHashMap<Cid, Vec<u8>>>,
}

struct BlockNodes {
    nodes: Arc<Nodes>,
    blocks: Arc<RapidHashMap<Cid, Vec<u8>>>,
}

#[async_trait]
impl TreeSource for WithBlocks {
    type Exchange = ProllyExchange;
    type Nodes = BlockNodes;

    async fn answer(
        &self,
        _peer: &PeerId,
        _request: &ProllyRootRequest,
    ) -> Result<(ProllyRootAnswer, Option<BlockNodes>)> {
        Ok((
            ProllyRootAnswer::serving(Some(node_cid(&self.root))),
            Some(BlockNodes {
                nodes: Arc::clone(&self.nodes),
                blocks: Arc::clone(&self.blocks),
            }),
        ))
    }
}

#[async_trait]
impl NodeSource for BlockNodes {
    async fn node(&mut self, hash: &Hash) -> Result<Option<Vec<u8>>> {
        Ok(self.nodes.0.get(hash).map(|node| node.encode()))
    }

    async fn block(&mut self, cid: &Cid) -> Result<Option<Vec<u8>>> {
        Ok(self.blocks.get(cid).cloned())
    }
}

fn block_cid(n: u8) -> Cid {
    Cid::new_v1(0x71, *node_cid(&Hash::of(&[n])).hash())
}

#[test]
fn a_block_up_to_the_message_limit_is_fetched_alone_and_one_past_it_is_refused() {
    run(async {
        let mut nodes = Nodes::default();
        let tree = build(&mut nodes, None).await;
        let sizes = [
            2 * 1024 * 1024,
            10,
            MAX_PULL_BLOCK_BYTES,
            MAX_PULL_BLOCK_BYTES + 1,
        ];
        let mut blocks = RapidHashMap::new();
        for (n, size) in sizes.iter().enumerate() {
            blocks.insert(block_cid(n as u8), vec![n as u8; *size]);
        }
        let peer_seeds = seeds();
        let source = WithBlocks {
            root: tree.root().unwrap(),
            nodes: Arc::new(nodes.clone()),
            blocks: Arc::new(blocks),
        };
        let handler = PullHandler::new(source, MessageSigner::from_seeds(&peer_seeds).unwrap());
        let mut config = PincEndpointConfig::new(peer_seeds, loopback());
        config.max_connections = 8;
        config.stream_protocols = vec![(protocol(), Arc::new(handler))];
        let server = TestNode::with_config(config).await;
        let opener = TestNode::spawn().await;
        connect(&opener.transport, &server.transport).await;
        let (_, pull) = Pull::open::<ProllyExchange>(
            &opener.transport,
            &server.id,
            Vec::new(),
            &protocol(),
            &opener.transport.message_signer(),
            ProllyRootRequest::new(TREE.to_vec()),
        )
        .await
        .unwrap();
        let mut walk = pull
            .walk(&nodes, &tree, NonZeroUsize::new(8).unwrap())
            .await
            .unwrap();
        assert!(walk
            .next(&mut Vec::new(), NonZeroUsize::new(64).unwrap())
            .await
            .unwrap());
        let fetched = walk
            .fetch_blocks((0..3).map(block_cid).collect())
            .await
            .unwrap();
        let lengths: Vec<_> = fetched.iter().map(|(_, bytes)| bytes.len()).collect();
        assert_eq!(lengths, sizes[..3]);
        // A limit ends a fetch after the reply that reaches it, and what is
        // left comes with the next one.
        let mut wanted: std::collections::VecDeque<_> = (0..3).map(block_cid).collect();
        let mut batches = 0;
        let mut taken = Vec::new();
        while !wanted.is_empty() {
            let batch = walk.fetch_within(&mut wanted, 1).await.unwrap();
            assert!(!batch.is_empty(), "a batch took nothing");
            taken.extend(batch.into_iter().map(|(cid, _)| cid));
            batches += 1;
        }
        assert_eq!(taken, (0..3).map(block_cid).collect::<Vec<_>>());
        assert!(batches > 1, "the limit never ended a batch");
        let refused = walk.fetch_blocks(vec![block_cid(3)]).await;
        assert!(
            matches!(refused, Err(Error::PullUnanswered { .. })),
            "a block past the message limit was answered: {refused:?}"
        );
        drop(walk);
        opener.shutdown().await;
        server.shutdown().await;
    });
}
