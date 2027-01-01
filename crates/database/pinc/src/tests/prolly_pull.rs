//! The prolly tree pull between two endpoints: equal roots end at once, one
//! changed leaf fetches one path, and a message that is not signed by its
//! sender is never answered or taken.

mod replies;

use std::num::{NonZeroU32, NonZeroUsize};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;

use async_trait::async_trait;
use p2p::message::{
    encode_signed, ProllyNodeRequest, ProllyRootAnswer, ProllyRootRequest, SignedMessage,
};
use p2p::transport::PeerId;
use prolly::{tree::DEFAULT_TARGET, Difference, Hash, Node, Store, Tree};
use rapidhash::{HashSetExt, RapidHashMap, RapidHashSet};

use super::{connect, loopback, run, seeds, TestNode, IO_TIMEOUT};
use crate::prolly_pull::{
    node_cid, stream_protocol, NodeSource, ProllyExchange, Pull, PullHandler, TreeSource,
    PROLLY_PULL_TAG,
};
use crate::{
    wire, Error, InboundStream, MessageSigner, PincEndpointConfig, PincTransport, Result,
    StreamHandler, StreamProtocol,
};

const TREE: &[u8] = b"tree";

/// A store that keeps every node it is given, so a tree's nodes can be
/// served by hash.
#[derive(Clone, Default)]
struct Nodes(RapidHashMap<Hash, Arc<Node>>);

impl Store for Nodes {
    async fn get(&self, hash: &Hash) -> prolly::Result<Option<Arc<Node>>> {
        Ok(self.0.get(hash).cloned())
    }

    async fn put(&mut self, node: Node) -> prolly::Result<Hash> {
        let hash = node.hash();
        self.0.entry(hash).or_insert_with(|| Arc::new(node));
        Ok(hash)
    }
}

impl Nodes {
    /// The hashes of the nodes under `root`.
    fn reachable(&self, root: Option<Hash>) -> RapidHashSet<Hash> {
        let mut seen = RapidHashSet::new();
        let mut next: Vec<Hash> = root.into_iter().collect();
        while let Some(hash) = next.pop() {
            if !seen.insert(hash) {
                continue;
            }
            let node = &self.0[&hash];
            if node.level > 0 {
                next.extend(
                    node.items
                        .iter()
                        .map(|item| Hash::from_slice(&item.value).unwrap()),
                );
            }
        }
        seen
    }
}

/// Serves one tree under the selector [`TREE`], counting what it serves.
struct Source {
    root: Option<Hash>,
    nodes: Arc<Nodes>,
    answers: Arc<AtomicUsize>,
    served: Arc<AtomicUsize>,
}

struct Served {
    nodes: Arc<Nodes>,
    served: Arc<AtomicUsize>,
}

#[async_trait]
impl TreeSource for Source {
    type Exchange = ProllyExchange;
    type Nodes = Served;

    async fn answer(
        &self,
        _peer: &PeerId,
        request: &ProllyRootRequest,
    ) -> Result<(ProllyRootAnswer, Option<Served>)> {
        self.answers.fetch_add(1, Ordering::Relaxed);
        if request.tree != TREE {
            return Ok((ProllyRootAnswer::none(), None));
        }
        let served = Served {
            nodes: Arc::clone(&self.nodes),
            served: Arc::clone(&self.served),
        };
        Ok((
            ProllyRootAnswer::serving(self.root.as_ref().map(node_cid)),
            Some(served),
        ))
    }
}

#[async_trait]
impl NodeSource for Served {
    async fn node(&mut self, hash: &Hash) -> Result<Option<Vec<u8>>> {
        let node = self.nodes.0.get(hash).map(|node| node.encode());
        if node.is_some() {
            self.served.fetch_add(1, Ordering::Relaxed);
        }
        Ok(node)
    }
}

fn key(k: u32) -> Vec<u8> {
    k.to_be_bytes().to_vec()
}

fn target() -> NonZeroU32 {
    DEFAULT_TARGET
}

/// 2,000 entries: three levels at the default target.
async fn build(store: &mut Nodes, changed: Option<u32>) -> Tree {
    let entries = (0..2000u32).map(|k| {
        let value = if Some(k) == changed {
            vec![0xff]
        } else {
            vec![k as u8]
        };
        (key(k), value)
    });
    Tree::build(store, target(), entries).await.unwrap()
}

fn protocol() -> StreamProtocol {
    stream_protocol(PROLLY_PULL_TAG)
}

/// A node serving `root` from `nodes`, and what its source counts.
struct Responder {
    node: TestNode,
    answers: Arc<AtomicUsize>,
    served: Arc<AtomicUsize>,
}

async fn responder(root: Option<Hash>, nodes: Nodes) -> Responder {
    let peer_seeds = seeds();
    let signer = MessageSigner::from_seeds(&peer_seeds).unwrap();
    let answers = Arc::new(AtomicUsize::new(0));
    let served = Arc::new(AtomicUsize::new(0));
    let source = Source {
        root,
        nodes: Arc::new(nodes),
        answers: Arc::clone(&answers),
        served: Arc::clone(&served),
    };
    let handler = Arc::new(PullHandler::new(source, signer)) as Arc<dyn StreamHandler>;
    let mut config = PincEndpointConfig::new(peer_seeds, loopback());
    config.max_connections = 8;
    config.stream_protocols = vec![(protocol(), handler)];
    Responder {
        node: TestNode::with_config(config).await,
        answers,
        served,
    }
}

/// Pulls `TREE` from `responder` into `local`, read from `store`: the
/// differences and the nodes taken.
async fn pull(
    opener: &PincTransport,
    responder: &PeerId,
    store: &Nodes,
    local: &Tree,
) -> (Vec<Difference>, usize) {
    let (_, pull) = Pull::open::<ProllyExchange>(
        opener,
        responder,
        Vec::new(),
        &protocol(),
        &opener.message_signer(),
        ProllyRootRequest::new(TREE.to_vec()),
    )
    .await
    .unwrap();
    let mut walk = pull
        .walk(store, local, NonZeroUsize::new(8).unwrap())
        .await
        .unwrap();
    let mut out = Vec::new();
    while !walk
        .next(&mut out, NonZeroUsize::new(64).unwrap())
        .await
        .unwrap()
    {}
    let received = walk.nodes_received();
    walk.finish().await.unwrap();
    (out, received)
}

#[test]
fn equal_roots_end_the_pull_at_once() {
    run(async {
        let mut nodes = Nodes::default();
        let tree = build(&mut nodes, None).await;
        let server = responder(tree.root(), nodes.clone()).await;
        let opener = TestNode::spawn().await;
        connect(&opener.transport, &server.node.transport).await;
        let (differences, received) = pull(&opener.transport, &server.node.id, &nodes, &tree).await;
        assert!(differences.is_empty());
        assert_eq!(received, 0);
        assert_eq!(server.answers.load(Ordering::Relaxed), 1);
        assert_eq!(server.served.load(Ordering::Relaxed), 0);
        opener.shutdown().await;
        server.node.shutdown().await;
    });
}

#[test]
fn one_changed_leaf_fetches_one_path() {
    run(async {
        let mut local_nodes = Nodes::default();
        let local = build(&mut local_nodes, None).await;
        let height = local_nodes.0[&local.root().unwrap()].level as usize + 1;
        assert!(height >= 3, "the tree is {height} levels");
        let held = local_nodes.reachable(local.root());
        // A change whose new nodes are one root-to-leaf path: one that moves
        // no chunk boundary on any level.
        let (changed, remote, remote_nodes) = {
            let mut found = None;
            for k in (0..2000u32).step_by(37) {
                let mut nodes = Nodes::default();
                let tree = build(&mut nodes, Some(k)).await;
                let fresh = nodes
                    .reachable(tree.root())
                    .into_iter()
                    .filter(|hash| !held.contains(hash))
                    .count();
                if fresh == height {
                    found = Some((k, tree, nodes));
                    break;
                }
            }
            found.expect("some change rewrites one path")
        };
        let server = responder(remote.root(), remote_nodes).await;
        let opener = TestNode::spawn().await;
        connect(&opener.transport, &server.node.transport).await;
        let (differences, received) =
            pull(&opener.transport, &server.node.id, &local_nodes, &local).await;
        assert_eq!(
            differences,
            vec![Difference {
                key: key(changed),
                left: Some(vec![changed as u8]),
                right: Some(vec![0xff]),
            }]
        );
        assert_eq!(received, height);
        assert_eq!(server.served.load(Ordering::Relaxed), height);
        opener.shutdown().await;
        server.node.shutdown().await;
    });
}

#[test]
fn a_root_request_for_a_tree_not_served_offers_none_and_cannot_be_walked() {
    run(async {
        let mut nodes = Nodes::default();
        let tree = build(&mut nodes, None).await;
        let server = responder(tree.root(), nodes.clone()).await;
        let opener = TestNode::spawn().await;
        connect(&opener.transport, &server.node.transport).await;
        let (answer, pull) = Pull::open::<ProllyExchange>(
            &opener.transport,
            &server.node.id,
            Vec::new(),
            &protocol(),
            &opener.transport.message_signer(),
            ProllyRootRequest::new(b"other".to_vec()),
        )
        .await
        .unwrap();
        assert!(!answer.served);
        assert_eq!(pull.offered(), None);
        let walked = pull
            .walk(&nodes, &tree, NonZeroUsize::new(8).unwrap())
            .await;
        assert!(matches!(walked, Err(Error::PullUnanswered { .. })));
        opener.shutdown().await;
        server.node.shutdown().await;
    });
}

/// What the responder sends back on a stream opened with `request`, after
/// `then` is written to it: an error or the bytes up to its end.
async fn exchange(
    opener: &PincTransport,
    server: &PeerId,
    request: Vec<u8>,
    then: Option<Vec<u8>>,
) {
    let (mut send, mut recv) = opener
        .open_stream(server, Vec::new(), &protocol(), request)
        .await
        .unwrap();
    if let Some(then) = then {
        let mut length = [0u8; 4];
        recv.read_exact(&mut length).await.unwrap();
        let mut answer = vec![0u8; u32::from_be_bytes(length) as usize];
        recv.read_exact(&mut answer).await.unwrap();
        let _ = send.write_vec(wire::frame(&then).unwrap()).await;
    }
    let _ = send.finish().await;
    let rest = p2p::rt::time::timeout(IO_TIMEOUT, recv.read_to_end(1 << 20))
        .await
        .expect("the responder ends the stream");
    assert!(
        rest.map_or(true, |bytes| bytes.is_empty()),
        "the responder answered a message that was not signed by its sender"
    );
}

#[test]
#[mantra_macros::req_test("defra.view.sync.messages_signed")]
fn an_unsigned_or_badly_signed_root_request_is_never_answered() {
    run(async {
        let mut nodes = Nodes::default();
        let tree = build(&mut nodes, None).await;
        let server = responder(tree.root(), nodes).await;
        let opener = TestNode::spawn().await;
        connect(&opener.transport, &server.node.transport).await;
        let signer = opener.transport.message_signer();

        let mut unsigned = ProllyRootRequest::new(TREE.to_vec());
        signer.sign(&mut unsigned).unwrap();
        unsigned.replace_signature(Vec::new());
        exchange(
            &opener.transport,
            &server.node.id,
            encode_signed(&unsigned).unwrap(),
            None,
        )
        .await;

        let mut altered = ProllyRootRequest::new(TREE.to_vec());
        signer.sign(&mut altered).unwrap();
        altered.tree = b"tref".to_vec();
        exchange(
            &opener.transport,
            &server.node.id,
            encode_signed(&altered).unwrap(),
            None,
        )
        .await;

        let mut other = ProllyRootRequest::new(TREE.to_vec());
        MessageSigner::from_seeds(&seeds())
            .unwrap()
            .sign(&mut other)
            .unwrap();
        exchange(
            &opener.transport,
            &server.node.id,
            encode_signed(&other).unwrap(),
            None,
        )
        .await;

        assert_eq!(server.answers.load(Ordering::Relaxed), 0);
        opener.shutdown().await;
        server.node.shutdown().await;
    });
}

#[test]
#[mantra_macros::req_test("defra.view.sync.messages_signed")]
fn a_badly_signed_node_request_is_never_answered() {
    run(async {
        let mut nodes = Nodes::default();
        let tree = build(&mut nodes, None).await;
        let server = responder(tree.root(), nodes).await;
        let opener = TestNode::spawn().await;
        connect(&opener.transport, &server.node.transport).await;
        let signer = opener.transport.message_signer();
        let mut root = ProllyRootRequest::new(TREE.to_vec());
        signer.sign(&mut root).unwrap();
        let mut nodes = ProllyNodeRequest::new(vec![node_cid(&tree.root().unwrap())]);
        signer.sign(&mut nodes).unwrap();
        let mut signature = nodes.replace_signature(Vec::new());
        signature[0] ^= 1;
        nodes.replace_signature(signature);
        exchange(
            &opener.transport,
            &server.node.id,
            encode_signed(&root).unwrap(),
            Some(encode_signed(&nodes).unwrap()),
        )
        .await;
        assert_eq!(server.answers.load(Ordering::Relaxed), 1);
        assert_eq!(server.served.load(Ordering::Relaxed), 0);
        opener.shutdown().await;
        server.node.shutdown().await;
    });
}

/// Answers every root request with an answer that does not verify: unsigned,
/// or signed and then changed.
struct Forger {
    signer: MessageSigner,
    unsigned: bool,
}

#[async_trait]
impl StreamHandler for Forger {
    async fn handle(&self, stream: &mut InboundStream) {
        stream.request.release();
        let mut answer = ProllyRootAnswer::serving(None);
        self.signer.sign(&mut answer).unwrap();
        if self.unsigned {
            answer.replace_signature(Vec::new());
        } else {
            answer.served = false;
        }
        let bytes = wire::frame(&encode_signed(&answer).unwrap()).unwrap();
        if stream.send.write_vec(bytes).await.is_ok() {
            let _ = stream.send.finish().await;
        }
    }
}

#[test]
#[mantra_macros::req_test("defra.view.sync.messages_signed")]
fn an_unsigned_or_badly_signed_answer_is_taken_as_no_answer() {
    run(async {
        for unsigned in [true, false] {
            let peer_seeds = seeds();
            let forger = Forger {
                signer: MessageSigner::from_seeds(&peer_seeds).unwrap(),
                unsigned,
            };
            let mut config = PincEndpointConfig::new(peer_seeds, loopback());
            config.max_connections = 8;
            config.stream_protocols = vec![(protocol(), Arc::new(forger))];
            let server = TestNode::with_config(config).await;
            let opener = TestNode::spawn().await;
            connect(&opener.transport, &server.transport).await;
            let opened = Pull::open::<ProllyExchange>(
                &opener.transport,
                &server.id,
                Vec::new(),
                &protocol(),
                &opener.transport.message_signer(),
                ProllyRootRequest::new(TREE.to_vec()),
            )
            .await;
            assert!(
                matches!(opened, Err(Error::PullUnanswered { .. })),
                "an answer that does not verify was taken"
            );
            opener.shutdown().await;
            server.shutdown().await;
        }
    });
}
