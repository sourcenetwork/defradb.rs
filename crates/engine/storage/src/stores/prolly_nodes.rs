//! Prolly tree nodes in regolith, one ContentAddressed key per node
//! (`proofs/tla/ProllyNodeCache.tla`).
//!
//! A node is stored under `t` and the CID of its encoding (raw codec,
//! SHA-256), so regolith classifies every node key as content addressed: a
//! put is blind and never conflicts, and a read is never validated. A node
//! never changes once named, so any copy of one, here or in a
//! [`prolly::Cached`] in front of this store, is never stale.
//!
//! Pending nodes and a tree's roots commit together, in the publication's
//! own transaction or in a caller's ([`Publication::stage`]). Each tree's
//! roots live under a key of their own, so publications of different trees
//! never conflict. A view generation's persisted view-level tree has its root
//! beside the view's own state instead (`h/vp/`, [`ViewTreeRootKey`]), written
//! by the view transaction that writes the tree's new nodes.
//! Reclamation marks from every tree's roots, those of views included, in a
//! snapshot, then scans them validated before deleting a page's unmarked node
//! keys (`reclaim`).
//! A tree's roots carry the order of their publication beside them, so a
//! publication taken before the one that wrote them is refused instead of
//! replacing them (`proofs/tla/ProllyPublicationOrder.tla`).
//! The `t` key family, `x/prolly-roots/` and `x/prolly-publication/` are
//! outside the namespaces traversed by namespace dump and purge operations.

use std::collections::hash_map::Entry;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;

use bytes::Bytes;
use cid::{multihash::Multihash, Cid};
use prolly::{Hash, Node};
use rapidhash::{HashMapExt, RapidHashMap};

use crate::corekv::{transact, IterOptions, Reader, RetryOptions, Store};
use crate::dyn_store::DynStore;
use crate::keys::view::ViewTreeRootKey;
use crate::namespace::Namespace;

mod publish;
mod reclaim;
mod schedule;
mod txn;

pub use publish::Publication;
#[cfg(test)]
use reclaim::{LiveRoots, LiveRootsFuture};
pub use reclaim::{Marks, ReclaimPage};
pub use schedule::{reclaim_every, RECLAIM_PERIOD};
pub use txn::{ProllyTxn, ProllyTxnFuture};

/// The multicodec of raw bytes.
const RAW: u64 = 0x55;
/// The multihash code of SHA-256.
const SHA2_256: u64 = 0x12;

/// The bytes every node key starts with (`families`).
const PREFIX: u8 = b't';

// Ordinary keys, one per tree, so a publication validates its own tree's
// roots and reclaim validates the whole family with one scan.
const ROOTS_PREFIX: &[u8] = b"x/prolly-roots/";

// An Ordinary key per tree, written with its roots: the handle and put
// generation of the publication that wrote them, so a stage reads it
// validated beside them.
const ORDER_PREFIX: &[u8] = b"x/prolly-publication/";

/// How many node keys one bounded sweep examines before it resumes.
pub const NODES_PER_SWEEP: usize = 8192;

/// How many times the nodes still pending a publication leaves its pending
/// map's capacity may exceed them by before [`ProllyNodes::published`] gives
/// the capacity back.
const PENDING_SLACK: usize = 4;

/// A node put and not yet written: its encoding, and the put generation of
/// its latest put (`ProllyNodes::published` keeps it when that is newer than
/// the publication's).
#[derive(Clone)]
struct Pending {
    bytes: Vec<u8>,
    put: u64,
}

/// A [`prolly::Store`] over a regolith store.
///
/// Every tree in the store has one publisher, which passes the tree's
/// complete live roots to each of its publications. Other handles may read
/// nodes and publish other trees. Reclaim keeps what any tree's roots reach.
pub struct ProllyNodes {
    store: DynStore,
    retry: RetryOptions,
    pending: Arc<RapidHashMap<Hash, Pending>>,
    pending_bytes: usize,
    generation: u64,
    /// Names this handle among the stores' owners across processes and
    /// restarts: [`new_owner`].
    owner: u128,
}

impl ProllyNodes {
    /// Nodes in `store`, written with their root under `retry`.
    pub fn new<S>(store: Arc<S>, retry: RetryOptions) -> Self
    where
        S: Store + 'static,
    {
        Self {
            store: DynStore::from_arc(store),
            retry,
            pending: Arc::new(RapidHashMap::new()),
            pending_bytes: 0,
            generation: 0,
            owner: new_owner(),
        }
    }

    /// The encoded bytes of the nodes put and not yet written.
    pub fn pending_bytes(&self) -> usize {
        self.pending_bytes
    }

    /// Takes a publication of `roots`, the complete live roots of the tree
    /// `tree` names (see [`ProllyNodes::publish`] for what they must hold).
    /// It carries the nodes pending now; nodes put afterwards wait for the
    /// next one.
    ///
    /// Stage it in every attempt of the transaction that commits the roots
    /// ([`Publication::stage`]), then hand it to [`Self::published`] once that
    /// transaction committed. A node put while a publication is out copies
    /// the pending set once.
    ///
    /// Publications of one tree may overlap, and may commit in any order, but
    /// the roots of the one taken last are the ones that stay: staging a
    /// publication after a later one of the same handle committed fails (see
    /// [`Publication::stage`]), and the caller drops it without calling
    /// [`Self::published`].
    pub fn publication(&mut self, tree: &[u8], roots: &[Hash]) -> Publication {
        let taken = self.generation;
        self.generation += 1;
        Publication {
            writes: Arc::clone(&self.pending),
            key: roots_key(tree),
            order: order_key(tree),
            roots: roots.to_vec(),
            taken,
            owner: self.owner,
        }
    }

    /// Drops the pending nodes `publication` carried, once the transaction
    /// that staged it committed. A node put after it was taken stays pending,
    /// even when the publication carried the same node. After a failed or
    /// dropped commit, skip this call: every node stays for the next
    /// publication. Skip it too for a publication refused as stale: no commit
    /// happened, and the call for the newer publication already dropped the
    /// nodes the stale one carried.
    pub fn published(&mut self, publication: Publication) {
        let taken = publication.taken;
        drop(publication);
        let pending = Arc::make_mut(&mut self.pending);
        pending.retain(|_, node| node.put > taken);
        self.pending_bytes = pending.values().map(|node| node.bytes.len()).sum();
        // Memory follows the nodes still pending, not the largest set a
        // publication carried.
        if pending.capacity() > PENDING_SLACK * pending.len().max(PENDING_SLACK) {
            pending.shrink_to_fit();
        }
    }

    /// Replaces the live roots of the tree `tree` names and writes the nodes
    /// they need in one commit of its own: [`Self::publication`],
    /// [`Publication::stage`] in a transaction, then [`Self::published`].
    /// Only the tree's publisher may publish it. Include the roots readers
    /// still need. Empty `roots` remove the tree, leaving the nodes only it
    /// reached to reclaim.
    ///
    /// Every successful call replaces the tree's previous roots in full,
    /// including when called through a different handle; other trees' roots
    /// stay as they are.
    ///
    /// Pending nodes remain encoded in memory until a successful publication.
    /// The commit writes the reachable pending nodes and drops the rest from
    /// the buffer. A failed publication retains the buffer for retry.
    /// Publication skips subtrees whose hashes are reachable by key from the
    /// tree's previous roots. Other subtrees are checked and written as
    /// needed.
    ///
    /// A build must fit the process's memory budget and Regolith's 1 GiB
    /// record limit. Before using this store for production-sized builds,
    /// cap the pending set or spill it under a provisional root (#4044).
    pub async fn publish(&mut self, tree: &[u8], roots: &[Hash]) -> crate::Result<()> {
        let publication = self.publication(tree, roots);
        transact::<_, ()>(&self.store, self.retry, None, Box::new(publication.clone()))
            .await
            .map_err(crate::corekv::RetryAttemptError::into_storage)?;
        self.published(publication);
        Ok(())
    }
}

/// A name for one handle of a store's publication owner: the time it was
/// created and a count of the handles this process made. Two handles never
/// share one in practice, across restarts or within a process.
fn new_owner() -> u128 {
    static HANDLES: AtomicU64 = AtomicU64::new(0);
    let nanos = web_time::SystemTime::now()
        .duration_since(web_time::UNIX_EPOCH)
        .map_or(0, |elapsed| elapsed.as_nanos() as u64);
    (u128::from(nanos) << 64) | u128::from(HANDLES.fetch_add(1, Ordering::Relaxed))
}

/// The regolith key of the node `hash` names.
pub fn node_key(hash: &Hash) -> Vec<u8> {
    let digest = Multihash::<64>::wrap(SHA2_256, &hash.0).expect("a 32-byte digest fits in 64");
    let mut key = vec![PREFIX];
    key.extend_from_slice(&Cid::new_v1(RAW, digest).to_bytes());
    key
}

/// Whether `key` is a node key, as [`node_key`] writes one.
pub fn is_node_key(key: &[u8]) -> bool {
    node_hash(key).is_some()
}

fn store_error(error: impl std::fmt::Display) -> prolly::Error {
    prolly::Error::Store(error.to_string())
}

fn reclaim_error(source: crate::Error) -> crate::Error {
    crate::Error::ProllyReclaim(Box::new(source))
}

fn node_hash(key: &[u8]) -> Option<Hash> {
    let cid = Cid::try_from(key.strip_prefix(&[PREFIX])?).ok()?;
    if cid.version() != cid::Version::V1 || cid.codec() != RAW || cid.hash().code() != SHA2_256 {
        return None;
    }
    Hash::from_slice(cid.hash().digest()).ok()
}

async fn node_keys(
    store: &dyn Store,
    start: Option<&[u8]>,
    limit: usize,
) -> crate::Result<(Vec<Vec<u8>>, Option<Vec<u8>>)> {
    let mut options = IterOptions::new()
        .with_prefix(vec![PREFIX])
        .with_keys_only(true);
    if let Some(start) = start {
        options = options.with_start(start.to_vec());
    }
    let txn = store.new_txn(true).await?;
    let mut scan = txn.iterator(options).await?;
    let mut keys = Vec::with_capacity(limit.min(128));
    let mut page_end = None;
    for _ in 0..limit {
        let Some(pair) = scan.next().await? else {
            page_end = None;
            break;
        };
        if node_hash(&pair.key).is_some() {
            keys.push(pair.key.to_vec());
        }
        let mut raw_key = pair.key.to_vec();
        raw_key.push(0);
        page_end = Some(raw_key);
    }
    scan.close().await?;
    txn.discard();
    Ok((keys, page_end))
}

/// The key that holds the live roots of the tree `tree` names.
fn order_key(tree: &[u8]) -> Vec<u8> {
    [ORDER_PREFIX, tree].concat()
}

fn roots_key(tree: &[u8]) -> Vec<u8> {
    [ROOTS_PREFIX, tree].concat()
}

fn decode_roots(bytes: &[u8]) -> crate::corekv::Result<Vec<Hash>> {
    bytes
        .chunks(32)
        .map(|bytes| Hash::from_slice(bytes).map_err(node_error))
        .collect()
}

/// The live roots under `key`, one tree's.
async fn read_roots<V>(view: &V, key: &[u8]) -> crate::corekv::Result<Vec<Hash>>
where
    V: ProllyTxn + ?Sized,
{
    decode_roots(&view.read(key).await?.unwrap_or_default())
}

/// Every tree's live roots, from one scan of the root keys and one of the
/// view-level trees' roots. A `validated` scan makes a publication of any
/// tree that commits first, a new tree's included, run the reader's attempt
/// again.
async fn all_roots<R>(reader: &R, validated: bool) -> crate::corekv::Result<Vec<Hash>>
where
    R: Reader + ?Sized,
{
    let options = IterOptions::new()
        .with_prefix(ROOTS_PREFIX.to_vec())
        .with_validation(validated);
    let mut scan = reader.iterator(options).await?;
    let mut roots = Vec::new();
    while let Some(pair) = scan.next().await? {
        roots.extend(decode_roots(&pair.value)?);
    }
    scan.close().await?;
    view_tree_roots(reader, validated, &mut roots).await?;
    Ok(roots)
}

/// Adds to `roots` the root of every persisted view-level tree. A key with
/// no value is a generation whose tree is empty.
async fn view_tree_roots<R>(
    reader: &R,
    validated: bool,
    roots: &mut Vec<Hash>,
) -> crate::corekv::Result<()>
where
    R: Reader + ?Sized,
{
    let prefix = [&[Namespace::Headstore.prefix()], ViewTreeRootKey::START].concat();
    let options = IterOptions::new()
        .with_prefix(prefix)
        .with_validation(validated);
    let mut scan = reader.iterator(options).await?;
    while let Some(pair) = scan.next().await? {
        if !pair.value.is_empty() {
            roots.push(Hash::from_slice(&pair.value).map_err(node_error)?);
        }
    }
    scan.close().await
}

fn node_error(error: prolly::Error) -> crate::corekv::Error {
    crate::corekv::Error::Other(error.to_string())
}

fn add_children(bytes: &[u8], pending: &mut Vec<Hash>) -> crate::corekv::Result<()> {
    let node = Node::decode(bytes).map_err(node_error)?;
    if node.level > 0 {
        for item in node.items {
            pending.push(Hash::from_slice(&item.value).map_err(node_error)?);
        }
    }
    Ok(())
}

async fn read_node<V>(view: &V, hash: Hash) -> crate::corekv::Result<Bytes>
where
    V: ProllyTxn + ?Sized,
{
    view.read(&node_key(&hash))
        .await?
        .ok_or_else(|| node_error(prolly::Error::MissingNode(hash)))
}

impl prolly::Store for ProllyNodes {
    async fn get(&self, hash: &Hash) -> prolly::Result<Option<Arc<Node>>> {
        if let Some(pending) = self.pending.get(hash) {
            return Node::decode(&pending.bytes).map(|node| Some(Arc::new(node)));
        }
        let txn = self.store.new_txn(true).await.map_err(store_error)?;
        let read = txn.get(&node_key(hash)).await;
        txn.discard();
        match read.map_err(store_error)? {
            Some(bytes) => Node::decode(&bytes).map(|node| Some(Arc::new(node))),
            None => Ok(None),
        }
    }

    async fn put(&mut self, node: Node) -> prolly::Result<Hash> {
        let bytes = node.encode();
        let hash = Hash::of(&bytes);
        let put = self.generation;
        if self.pending.get(&hash).is_some_and(|node| node.put == put) {
            return Ok(hash);
        }
        match Arc::make_mut(&mut self.pending).entry(hash) {
            Entry::Occupied(mut entry) => entry.get_mut().put = put,
            Entry::Vacant(entry) => {
                self.pending_bytes += bytes.len();
                entry.insert(Pending { bytes, put });
            }
        }
        Ok(hash)
    }
}

#[cfg(all(test, not(target_arch = "wasm32")))]
#[path = "prolly_nodes_tests.rs"]
mod tests;

#[cfg(all(test, not(target_arch = "wasm32")))]
#[path = "prolly_nodes_publish_tests.rs"]
mod publish_tests;
