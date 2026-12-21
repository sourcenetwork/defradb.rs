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
//! never conflict. Reclamation marks from every tree's roots in a snapshot,
//! then scans them validated before deleting a page's unmarked node keys
//! (`reclaim`).
//! The `t` key family and `x/prolly-roots/` are outside the namespaces
//! traversed by namespace dump and purge operations.

use std::collections::hash_map::Entry;
use std::sync::Arc;

use bytes::Bytes;
use cid::{multihash::Multihash, Cid};
use prolly::{Hash, Node};
use rapidhash::{HashMapExt, RapidHashMap};

use crate::corekv::{transact, IterOptions, Reader, RetryOptions, Store};

mod publish;
mod reclaim;
mod schedule;
mod txn;

pub use publish::Publication;
#[cfg(test)]
use reclaim::{LiveRoots, LiveRootsFuture};
pub use reclaim::{Marks, ReclaimPage};
pub use schedule::reclaim_every;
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

/// How many node keys the node's scheduled reclaim examines a minute.
/// Tests also use it as one page that sweeps a whole tree at once.
pub const NODES_PER_SWEEP: usize = 8192;

/// How many node keys the node's scheduled reclaim examines per page. A
/// page's delete transaction reads the live roots validated, so a short page
/// keeps its window small enough to commit under about 2,700 publications a
/// second.
pub const NODES_PER_PAGE: usize = 64;

/// How long the node waits after each reclaim page: enough for at most
/// [`NODES_PER_SWEEP`] keys a minute at [`NODES_PER_PAGE`] keys a page,
/// rounded up to the next microsecond.
pub const RECLAIM_PERIOD: std::time::Duration = std::time::Duration::from_micros(
    (60_000_000 * NODES_PER_PAGE as u64).div_ceil(NODES_PER_SWEEP as u64),
);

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
pub struct ProllyNodes<S> {
    store: Arc<S>,
    retry: RetryOptions,
    pending: Arc<RapidHashMap<Hash, Pending>>,
    pending_bytes: usize,
    generation: u64,
}

impl<S> ProllyNodes<S> {
    /// Nodes in `store`, written with their root under `retry`.
    pub fn new(store: Arc<S>, retry: RetryOptions) -> Self {
        Self {
            store,
            retry,
            pending: Arc::new(RapidHashMap::new()),
            pending_bytes: 0,
            generation: 0,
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
    pub fn publication(&mut self, tree: &[u8], roots: &[Hash]) -> Publication {
        let taken = self.generation;
        self.generation += 1;
        Publication {
            writes: Arc::clone(&self.pending),
            key: roots_key(tree),
            roots: roots.to_vec(),
            taken,
        }
    }

    /// Drops the pending nodes `publication` carried, once the transaction
    /// that staged it committed. A node put after it was taken stays pending,
    /// even when the publication carried the same node. After a failed or
    /// dropped commit, skip this call: every node stays for the next
    /// publication.
    pub fn published(&mut self, publication: Publication) {
        let taken = publication.taken;
        drop(publication);
        let pending = Arc::make_mut(&mut self.pending);
        pending.retain(|_, node| node.put > taken);
        self.pending_bytes = pending.values().map(|node| node.bytes.len()).sum();
        if pending.is_empty() {
            self.pending = Arc::new(RapidHashMap::new());
        }
    }
}

impl<S> ProllyNodes<S>
where
    S: Store + 'static,
{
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
        transact::<_, ()>(
            &*self.store,
            self.retry,
            None,
            Box::new(publication.clone()),
        )
        .await
        .map_err(crate::corekv::RetryAttemptError::into_storage)?;
        self.published(publication);
        Ok(())
    }
}

/// The regolith key of the node `hash` names.
pub fn node_key(hash: &Hash) -> Vec<u8> {
    let digest = Multihash::<64>::wrap(SHA2_256, &hash.0).expect("a 32-byte digest fits in 64");
    let mut key = vec![PREFIX];
    key.extend_from_slice(&Cid::new_v1(RAW, digest).to_bytes());
    key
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

async fn node_keys<S>(
    store: &S,
    start: Option<&[u8]>,
    limit: usize,
) -> crate::Result<(Vec<Vec<u8>>, Option<Vec<u8>>)>
where
    S: Store,
{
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

/// Every tree's live roots, from one scan of the root keys. A `validated`
/// scan makes a publication of any tree that commits first, a new tree's
/// included, run the reader's attempt again.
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
    Ok(roots)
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

impl<S> prolly::Store for ProllyNodes<S>
where
    S: Store + 'static,
{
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
