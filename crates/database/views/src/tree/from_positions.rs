//! The view-level tree built whole from a generation's position keys, in
//! key order, in memory: what a node pulling the view compares with its
//! peer's.

use std::num::NonZeroU32;

use datastore::NamespaceView;
use prolly::tree::{Tree, DEFAULT_TARGET};
use prolly::{Builder, Hash, MemStore};
use storage::corekv::{IterOptions, Iterator, Key, KvPair};
use storage::keys::view::{ViewGenerationKey, ViewPositionKey};

use super::root_key::{persisted_root, PersistedRoot};
use super::tree_key::tree_key;
use crate::error::{Error, Result};
use crate::generation::{Generation, GenerationRecord};

/// The most position keys one scan step reads.
const SCAN_PAGE_ENTRIES: usize = 256;
/// The most bytes of position keys one scan step reads.
const SCAN_PAGE_BYTES: usize = 64 * 1024;

/// The tree of `generation` of the view `view`, built in memory from a
/// snapshot scan of its position keys, the empty-group markers included.
pub async fn build_in_memory(
    datastore: &NamespaceView,
    view: u32,
    generation: u64,
) -> Result<(MemStore, Tree)> {
    let mut store = MemStore::new();
    let tree = Box::pin(build(datastore, view, generation, &mut store)).await?;
    Ok((store, tree))
}

/// The tree of `generation` of the view `view` to compare with a peer's whose
/// root is `remote`. When the kept root is the same, the two hold the same
/// entries (`ViewTreeEntry`'s `same_positions_same_root`): no position is
/// read, and the tree comes without its nodes, which a walk of two equal
/// trees never asks for.
pub async fn compared_tree(
    headstore: &NamespaceView,
    datastore: &NamespaceView,
    view: u32,
    generation: u64,
    remote: Option<Hash>,
) -> Result<(MemStore, Tree)> {
    if persisted_root(headstore, view, generation).await? == PersistedRoot::Kept(remote) {
        return Ok((MemStore::new(), Tree::from_root(remote, DEFAULT_TARGET)));
    }
    build_in_memory(datastore, view, generation).await
}

/// The tree a pull of the view `view` is answered from: its serving
/// generation's.
pub struct ServedTree {
    /// The serving generation, with the definition it holds output of.
    pub generation: Generation,
    /// The tree's root, `None` when it is empty. Its nodes are in the
    /// prolly-node store ([`read_node`](super::read_node)).
    pub root: Option<Hash>,
}

/// The tree of the generation the view `view` serves, from snapshot reads;
/// `None` before the view serves one, and while it serves plain rows, as one
/// just patched from `Dagless` to `Materialized` does until it is built again.
pub async fn served_tree(headstore: &NamespaceView, view: u32) -> Result<Option<ServedTree>> {
    let Some(bytes) = headstore
        .get_parts(&ViewGenerationKey::new(view).bytes(), &[])
        .await?
    else {
        return Ok(None);
    };
    let Some(generation) = GenerationRecord::decode(&bytes)?.serving else {
        return Ok(None);
    };
    Ok(
        match persisted_root(headstore, view, generation.id).await? {
            PersistedRoot::Kept(root) => Some(ServedTree { generation, root }),
            PersistedRoot::None => None,
        },
    )
}

/// The tree of the positions of `generation`, its nodes put into `store`.
async fn build<S>(
    datastore: &NamespaceView,
    view: u32,
    generation: u64,
    store: &mut S,
) -> Result<Tree>
where
    S: prolly::Store,
{
    let opts = IterOptions::new().with_prefix(ViewPositionKey::generation_prefix(view, generation));
    let mut iter = datastore.iterator(opts).await?;
    let built = push_all(iter.as_mut(), store, DEFAULT_TARGET).await;
    iter.close().await?;
    built
}

async fn push_all<S>(iter: &mut dyn Iterator, store: &mut S, target: NonZeroU32) -> Result<Tree>
where
    S: prolly::Store,
{
    let mut builder = Builder::new(target);
    loop {
        let mut pairs = Vec::new();
        let more = iter
            .next_page(SCAN_PAGE_ENTRIES, SCAN_PAGE_BYTES, &mut pairs)
            .await?;
        for pair in &pairs {
            let (key, value) = entry(pair)?;
            builder
                .push(store, key, value)
                .await
                .map_err(Error::ViewTree)?;
        }
        if !more {
            return builder.finish(store).await.map_err(Error::ViewTree);
        }
    }
}

/// The tree entry of the position `pair`.
fn entry(pair: &KvPair) -> Result<(Vec<u8>, Vec<u8>)> {
    let key = ViewPositionKey::parse(&pair.key)
        .ok_or_else(|| Error::CorruptPosition(String::from_utf8_lossy(&pair.key).into_owned()))?;
    Ok((
        tree_key(&key.grouping_id, key.output_index).to_vec(),
        pair.value.to_vec(),
    ))
}
