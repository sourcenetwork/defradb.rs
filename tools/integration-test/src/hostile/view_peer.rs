//! Peers that take part in a view's sync as no defra node does: one serves a
//! forged version whose history is junk, one serves a tree of junk items, one
//! serves a tree that is slow to walk, one holds the first push it gets, and
//! one keeps a pull open.

use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::Instant;

use async_trait::async_trait;
use cid::Cid;
use defra_core::block::generate_cid_from_bytes;
use defra_core::view_block::{GroupHeader, GroupKind, GroupingId, OutputDocument, ViewItem};
use defra_p2p_adapter::view_pull::{view_pull_protocol, ViewPullExchange};
use defra_p2p_adapter::view_push::view_push_protocol;
use defra_pinc::prolly_pull::{node_cid, NodeSource, Pull, PullHandler, TreeSource};
use defra_pinc::{verify_signed, InboundStream, MessageSigner, PeerSeeds, StreamHandler};
use ipld_core::ipld::Ipld;
use p2p::message::{
    decode_signed, encode_signed, ViewPullAnswer, ViewPullRequest, ViewPush, ViewPushReply, ViewRef,
};
use p2p::transport::PeerId;
use prolly::tree::DEFAULT_TARGET;
use prolly::{Hash, Item, MemStore, Node, Tree};
use regolith::sync::Event;
use serde::{Deserialize, Serialize};
use serde_json::json;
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

/// The values [`ForgedValue::TooManyValues`] puts in a list: with the list and
/// the output, more than an item may hold.
const TOO_MANY_VALUES: usize = 2_000_000;

/// The most previous versions a header may name.
const MAX_PARENTS: u32 = GroupHeader::MAX_PARENTS as u32;

/// How many versions lie between the served one and a forged one with a
/// [`ForgedHistory::Wide`] history: each naming [`MAX_PARENTS`], they name
/// more than a node looks at to compare two versions.
const WIDE_HISTORY: u32 = 3;

/// What a forged version names as its history.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ForgedHistory {
    /// So many parents that do not exist, a block of junk sent for each; with
    /// none, the version follows the one the node serves.
    Junk(usize),
    /// Real versions between the forged one and the served one, which only
    /// the last one a node comes to names.
    Wide,
    /// One real version of another group, which names the served one.
    OtherGroup,
}

impl Default for ForgedHistory {
    fn default() -> Self {
        Self::Junk(0)
    }
}

/// The CID of a block that does not exist.
fn nowhere(name: &str) -> Cid {
    generate_cid_from_bytes(name.as_bytes()).expect("a CID")
}

/// The headers of a [`ForgedHistory::Wide`] history of the version `served`.
fn wide_history(served: &Served) -> Vec<(Cid, Vec<u8>)> {
    let named = |version: u32, count: u32| -> Vec<Cid> {
        (0..count)
            .map(|n| nowhere(&format!("{version}/{n}")))
            .collect()
    };
    let encode = |parents: Vec<Cid>| {
        let header = GroupHeader {
            priority: served.header.priority + 1,
            parents,
            ..served.header.clone()
        };
        let (bytes, cid) = header.encode_with_cid().expect("the header encodes");
        (cid, bytes)
    };
    let mut history: Vec<_> = (1..WIDE_HISTORY)
        .map(|version| encode(named(version, MAX_PARENTS)))
        .collect();
    // A walk takes the parents from the greatest CID down.
    let least = history.iter().map(|(cid, _)| cid.to_bytes()).min();
    let link = (WIDE_HISTORY..)
        .map(|version| {
            let mut parents = named(version, MAX_PARENTS - 1);
            parents.push(served.item.group);
            encode(parents)
        })
        .find(|(cid, _)| Some(cid.to_bytes()) < least)
        .expect("a header with a smaller CID");
    history.push(link);
    history
}

/// The header of a version of another group than `served`'s, naming it.
fn other_group(served: &Served) -> (Cid, Vec<u8>) {
    let header = GroupHeader {
        // A document no node holds.
        key: vec![7; served.header.key.len()],
        priority: served.header.priority + 1,
        parents: vec![served.item.group],
        ..served.header.clone()
    };
    let (bytes, cid) = header.encode_with_cid().expect("the header encodes");
    (cid, bytes)
}

/// A value a forged version's output holds: text, or what no node takes.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ForgedValue {
    Text,
    ByteString,
    Link,
    TooManyValues,
}

impl ForgedValue {
    /// `item`'s canonical bytes with this value in place of each field of
    /// its output.
    fn replace_output(self, item: &ViewItem) -> Vec<u8> {
        let bytes = item.encode().expect("the item encodes");
        let mut block: BTreeMap<String, Ipld> =
            serde_ipld_dagcbor::from_slice(&bytes).expect("the item decodes");
        let Some(Ipld::Map(output)) = block.get_mut("output") else {
            panic!("an item's output is a map");
        };
        for value in output.values_mut() {
            *value = match self {
                Self::Text => Ipld::String("Fred".into()),
                Self::ByteString => Ipld::Bytes(b"John".to_vec()),
                Self::Link => Ipld::Link(item.group),
                Self::TooManyValues => Ipld::List(vec![Ipld::Null; TOO_MANY_VALUES]),
            };
        }
        serde_ipld_dagcbor::to_vec(&block).expect("the forged item encodes")
    }
}

/// A version that would follow a served one, with a forged history.
struct Forged {
    answer: ViewPullAnswer,
    nodes: MemStore,
    header: (Cid, Vec<u8>),
    item: (Cid, Vec<u8>),
    /// The headers of its history.
    history: BTreeMap<Vec<u8>, Vec<u8>>,
    /// The parents the peer sends junk for.
    junk: BTreeSet<Vec<u8>>,
    junk_sent: Arc<AtomicUsize>,
}

impl Forged {
    async fn new(
        served: &Served,
        history: ForgedHistory,
        value: Option<ForgedValue>,
        junk_sent: Arc<AtomicUsize>,
    ) -> Self {
        let (height, parents, junk, history) = match history {
            ForgedHistory::Junk(0) => (1, vec![served.item.group], Vec::new(), Vec::new()),
            ForgedHistory::Junk(parents) => {
                let junk: Vec<Cid> = (0..parents)
                    .map(|n| nowhere(&format!("ancestor {n}")))
                    .collect();
                (10, junk.clone(), junk, Vec::new())
            }
            ForgedHistory::Wide => {
                let history = wide_history(served);
                let parents = history.iter().map(|(cid, _)| *cid).collect();
                (2, parents, Vec::new(), history)
            }
            ForgedHistory::OtherGroup => {
                let other = other_group(served);
                (2, vec![other.0], Vec::new(), vec![other])
            }
        };
        let header = GroupHeader {
            priority: served.header.priority + height,
            parents,
            ..served.header.clone()
        };
        let (header_bytes, header_cid) = header.encode_with_cid().expect("the header encodes");
        let item = ViewItem {
            group: header_cid,
            ..served.item.clone()
        };
        let item_bytes = match value {
            Some(value) => value.replace_output(&item),
            None => item.encode().expect("the item encodes"),
        };
        let item_cid = generate_cid_from_bytes(&item_bytes).expect("a CID");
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
            history: history
                .into_iter()
                .map(|(cid, bytes)| (cid.to_bytes(), bytes))
                .collect(),
            junk: junk.iter().map(Cid::to_bytes).collect(),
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
        if let Some(header) = self.0.history.get(&cid.to_bytes()) {
            return Ok(Some(header.clone()));
        }
        Ok(self.0.junk.contains(&cid.to_bytes()).then(|| {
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

/// A peer serving a forged version.
pub struct ForgingPeer {
    _peer: HostilePeer,
    junk_sent: Arc<AtomicUsize>,
}

impl ForgingPeer {
    /// Connects to the node at `p2p_addrs` and offers it a version of
    /// `served`'s group that names `history`, and whose output holds `value`
    /// when there is one.
    pub async fn dial(
        p2p_addrs: &[String],
        served: &Served,
        history: ForgedHistory,
        value: Option<ForgedValue>,
    ) -> Self {
        let seeds = PeerSeeds::generate().expect("seeds");
        let signer = MessageSigner::from_seeds(&seeds).expect("a signer");
        let junk_sent = Arc::new(AtomicUsize::new(0));
        let forged = Arc::new(Forged::new(served, history, value, Arc::clone(&junk_sent)).await);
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

/// What the entries of a junk tree name.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum JunkKind {
    /// Small blocks that are no view items, each in a group of its own.
    #[default]
    NoItem,
    /// Valid items of one version whose header the peer does not send.
    NoHeader,
}

impl JunkKind {
    /// The `n`th entry: its group, its index and the block it names.
    fn entry(self, definition: Cid, n: u32) -> (GroupingId, u32, Vec<u8>) {
        match self {
            Self::NoItem => (
                GroupingId::derive(GroupKind::Source, &n.to_be_bytes()),
                0,
                format!("junk item {n}").into_bytes(),
            ),
            Self::NoHeader => {
                let item = ViewItem {
                    group: generate_cid_from_bytes(b"a header never sent").expect("a CID"),
                    index: u64::from(n),
                    output: OutputDocument::from_json(&json!({"name": "Fred"})).expect("an object"),
                    view: definition,
                };
                (
                    GroupingId::derive(GroupKind::Source, b"one group"),
                    n,
                    item.encode().expect("the item encodes"),
                )
            }
        }
    }
}

/// A tree whose entries name blocks no version can be made of.
struct Junk {
    answer: ViewPullAnswer,
    nodes: MemStore,
    items: BTreeMap<Vec<u8>, Vec<u8>>,
    /// The most junk items one pull took.
    most_taken: Arc<AtomicUsize>,
}

impl Junk {
    async fn new(
        definition: Cid,
        kind: JunkKind,
        items: u32,
        most_taken: Arc<AtomicUsize>,
    ) -> Self {
        let mut entries = BTreeMap::new();
        let mut blocks = BTreeMap::new();
        for n in 0..items {
            let (group, index, bytes) = kind.entry(definition, n);
            let cid = generate_cid_from_bytes(&bytes).expect("a CID").to_bytes();
            entries.insert(tree_key(&group, index).to_vec(), cid.clone());
            blocks.insert(cid, bytes);
        }
        let mut nodes = MemStore::new();
        let tree = Tree::build(&mut nodes, DEFAULT_TARGET, entries)
            .await
            .expect("the tree builds");
        Self {
            answer: ViewPullAnswer::serving(
                tree.root().as_ref().map(node_cid),
                definition,
                u64::from(items),
            ),
            nodes,
            items: blocks,
            most_taken,
        }
    }
}

/// Answers every view pull with the junk tree.
struct JunkSource(Arc<Junk>);

/// The junk tree's blocks, on one stream, and how many items it sent.
struct JunkNodes {
    junk: Arc<Junk>,
    taken: usize,
}

#[async_trait]
impl TreeSource for JunkSource {
    type Exchange = ViewPullExchange;
    type Nodes = JunkNodes;

    async fn answer(
        &self,
        _peer: &PeerId,
        _request: &ViewPullRequest,
    ) -> defra_pinc::Result<(ViewPullAnswer, Option<JunkNodes>)> {
        Ok((
            self.0.answer.clone(),
            Some(JunkNodes {
                junk: Arc::clone(&self.0),
                taken: 0,
            }),
        ))
    }
}

#[async_trait]
impl NodeSource for JunkNodes {
    async fn node(&mut self, hash: &Hash) -> defra_pinc::Result<Option<Vec<u8>>> {
        let node = prolly::Store::get(&self.junk.nodes, hash).await?;
        Ok(node.map(|node| node.encode()))
    }

    async fn block(&mut self, cid: &Cid) -> defra_pinc::Result<Option<Vec<u8>>> {
        let found = self.junk.items.get(&cid.to_bytes()).cloned();
        if found.is_some() {
            self.taken += 1;
            self.junk.most_taken.fetch_max(self.taken, Ordering::AcqRel);
        }
        Ok(found)
    }
}

/// A peer serving a view's definition with nothing but junk in its tree.
pub struct JunkPeer {
    _peer: HostilePeer,
    most_taken: Arc<AtomicUsize>,
}

impl JunkPeer {
    /// Connects to the node at `p2p_addrs` and offers it a tree of `items`
    /// junk entries of `kind` for `definition`.
    pub async fn dial(p2p_addrs: &[String], definition: Cid, kind: JunkKind, items: u32) -> Self {
        let seeds = PeerSeeds::generate().expect("seeds");
        let signer = MessageSigner::from_seeds(&seeds).expect("a signer");
        let most_taken = Arc::new(AtomicUsize::new(0));
        let junk = Junk::new(definition, kind, items, Arc::clone(&most_taken)).await;
        let handler = PullHandler::new(JunkSource(Arc::new(junk)), signer);
        let peer = HostilePeer::dial_serving(
            p2p_addrs,
            seeds,
            vec![(view_pull_protocol(), Arc::new(handler))],
        )
        .await;
        Self {
            _peer: peer,
            most_taken,
        }
    }

    /// The most junk items the node took in one pull.
    pub fn most_taken(&self) -> usize {
        self.most_taken.load(Ordering::Acquire)
    }
}

/// The tree nodes a [`CrowdedPeer`] puts under its root: half of what a pull
/// holds at once, so as many leaves of the first one fit beside them.
const CROWDED_BRANCHES: u32 = 32;

/// The children each of them names.
const CROWDED_CHILDREN: u32 = 1_200;

/// The entries of each leaf: as many as its size allows, each a 4-byte key and
/// nothing else.
const CROWDED_ENTRIES: u32 = 3_000;

/// A tree of as many entries and children as its nodes can hold, so a walk of
/// it has the longest queue. Only the leaves a pull asks for first exist.
struct Crowded {
    answer: ViewPullAnswer,
    nodes: BTreeMap<[u8; 32], Vec<u8>>,
    /// The longest a pull took, in milliseconds, from a node the peer sent to
    /// the next request or the pull's end.
    longest: AtomicU64,
    /// How many pulls ended.
    ended: AtomicUsize,
}

impl Crowded {
    fn new(definition: Cid) -> Self {
        let mut nodes = BTreeMap::new();
        let mut add = |level: u8, items: Vec<Item>| {
            let node = Node { level, items };
            let hash = node.hash();
            nodes.insert(hash.0, node.encode());
            (node.last_key().to_vec(), hash)
        };
        let child = |(key, hash): (Vec<u8>, Hash)| Item {
            key,
            value: hash.0.to_vec(),
        };
        let key = |branch: u32, leaf: u32, entry: u32| {
            let below = (branch * CROWDED_CHILDREN + leaf) * CROWDED_ENTRIES + entry;
            below.to_be_bytes().to_vec()
        };
        let mut branches = Vec::new();
        for branch in 0..CROWDED_BRANCHES {
            let children = (0..CROWDED_CHILDREN)
                .map(|leaf| {
                    if branch > 0 || leaf >= CROWDED_BRANCHES {
                        let last = key(branch, leaf, CROWDED_ENTRIES - 1);
                        let hash = Hash::of(&last);
                        return child((last, hash));
                    }
                    let entries = (0..CROWDED_ENTRIES)
                        .map(|entry| Item {
                            key: key(branch, leaf, entry),
                            value: Vec::new(),
                        })
                        .collect();
                    child(add(0, entries))
                })
                .collect();
            branches.push(child(add(1, children)));
        }
        let (_, root) = add(2, branches);
        Self {
            answer: ViewPullAnswer::serving(Some(node_cid(&root)), definition, 1),
            nodes,
            longest: AtomicU64::new(0),
            ended: AtomicUsize::new(0),
        }
    }
}

/// Answers every view pull with the crowded tree.
struct CrowdedSource(Arc<Crowded>);

/// The crowded tree's nodes, on one stream.
struct CrowdedNodes {
    tree: Arc<Crowded>,
    sent: Instant,
}

impl CrowdedNodes {
    /// Counts the time since the last node was sent.
    fn heard(&self) {
        let waited = u64::try_from(self.sent.elapsed().as_millis()).unwrap_or(u64::MAX);
        self.tree.longest.fetch_max(waited, Ordering::AcqRel);
    }
}

impl Drop for CrowdedNodes {
    fn drop(&mut self) {
        self.heard();
        self.tree.ended.fetch_add(1, Ordering::AcqRel);
    }
}

#[async_trait]
impl TreeSource for CrowdedSource {
    type Exchange = ViewPullExchange;
    type Nodes = CrowdedNodes;

    async fn answer(
        &self,
        _peer: &PeerId,
        _request: &ViewPullRequest,
    ) -> defra_pinc::Result<(ViewPullAnswer, Option<CrowdedNodes>)> {
        Ok((
            self.0.answer.clone(),
            Some(CrowdedNodes {
                tree: Arc::clone(&self.0),
                sent: Instant::now(),
            }),
        ))
    }
}

#[async_trait]
impl NodeSource for CrowdedNodes {
    async fn node(&mut self, hash: &Hash) -> defra_pinc::Result<Option<Vec<u8>>> {
        self.heard();
        let node = self.tree.nodes.get(&hash.0).cloned();
        self.sent = Instant::now();
        Ok(node)
    }
}

/// A peer serving a view's definition with a tree that is slow to walk.
pub struct CrowdedPeer {
    _peer: HostilePeer,
    tree: Arc<Crowded>,
}

impl CrowdedPeer {
    /// Connects to the node at `p2p_addrs` and offers it the tree for
    /// `definition`.
    pub async fn dial(p2p_addrs: &[String], definition: Cid) -> Self {
        let seeds = PeerSeeds::generate().expect("seeds");
        let signer = MessageSigner::from_seeds(&seeds).expect("a signer");
        let tree = Arc::new(Crowded::new(definition));
        let handler = PullHandler::new(CrowdedSource(Arc::clone(&tree)), signer);
        let peer = HostilePeer::dial_serving(
            p2p_addrs,
            seeds,
            vec![(view_pull_protocol(), Arc::new(handler))],
        )
        .await;
        Self { _peer: peer, tree }
    }

    /// The longest the node took over the nodes it was sent, in milliseconds,
    /// once a pull has ended.
    pub fn longest_wait(&self) -> Option<u64> {
        (self.tree.ended.load(Ordering::Acquire) > 0)
            .then(|| self.tree.longest.load(Ordering::Acquire))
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
    /// Connects to the node at `p2p_addrs` and opens a pull of `view`;
    /// `None` when the node answers that it does not serve that definition.
    pub async fn open(p2p_addrs: &[String], view: ViewRef) -> Option<Self> {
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
        answer
            .served()
            .is_some()
            .then_some(Self { _peer: peer, pull })
    }

    /// How many of the blocks `cids` the node sends on the open pull; a
    /// pull the node ends sends none.
    pub async fn read(&mut self, cids: Vec<Cid>) -> usize {
        self.pull
            .fetch_blocks(cids)
            .await
            .map_or(0, |blocks| blocks.len())
    }

    /// Asks in one request for `item`, then `times` times for `foreign`, a
    /// block that is not the view's: how long the node takes to answer with
    /// the item, or `None` when it does not.
    pub async fn read_beside(
        &mut self,
        item: Cid,
        foreign: Cid,
        times: usize,
    ) -> Option<std::time::Duration> {
        let mut wanted = VecDeque::from(vec![foreign; times]);
        wanted.push_front(item);
        let started = std::time::Instant::now();
        // The item passes the limit, so this is one request.
        let blocks = self.pull.fetch_within(&mut wanted, 1).await.ok()?;
        (blocks.len() == 1 && blocks[0].0 == item).then(|| started.elapsed())
    }
}
