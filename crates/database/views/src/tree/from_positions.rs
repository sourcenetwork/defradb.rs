//! The view-level tree built whole from a generation's position keys, in
//! key order: in memory for a pull under `MaterializedPerPull`, or kept,
//! when a view's storage changes to `Materialized`.

use std::num::NonZeroU32;

use datastore::NamespaceView;
use prolly::tree::{Tree, DEFAULT_TARGET};
use prolly::{Builder, Hash, MemStore};
use storage::corekv::{IterOptions, Iterator, Key, KvPair};
use storage::keys::view::{ViewGenerationKey, ViewPositionKey};

use super::node_store::TxnNodes;
use super::root_key::{persisted_root, read_node, write_root, PersistedRoot};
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
    let tree = Box::pin(build(datastore, view, generation, false, &mut store)).await?;
    Ok((store, tree))
}

/// Builds and keeps the tree of `generation` of the view `view`, in the
/// caller's transaction, from a validated scan of its position keys, so a
/// position written meanwhile aborts the transaction.
pub async fn persist(
    headstore: &NamespaceView,
    datastore: &NamespaceView,
    view: u32,
    generation: u64,
) -> Result<()> {
    let mut nodes = TxnNodes::new(headstore);
    let tree = Box::pin(build(datastore, view, generation, true, &mut nodes)).await?;
    nodes.write(tree.root()).await?;
    write_root(headstore, view, generation, tree.root()).await
}

/// The tree a pull of the view `view` is answered from: its serving
/// generation's, kept or built for the pull.
pub struct ServedTree {
    /// The serving generation, with the definition it holds output of.
    pub generation: Generation,
    /// The tree's root, `None` when it is empty.
    pub root: Option<Hash>,
    /// Where its nodes are.
    pub nodes: TreeNodes,
}

/// Where a served tree's nodes are.
pub enum TreeNodes {
    /// In the prolly-node store, under a kept root.
    Persisted,
    /// In memory, built for this pull.
    Memory(MemStore),
}

impl ServedTree {
    /// The encoding of the tree's node `hash`, if it holds one.
    pub async fn node(&self, headstore: &NamespaceView, hash: &Hash) -> Result<Option<Vec<u8>>> {
        match &self.nodes {
            TreeNodes::Persisted => read_node(headstore, hash).await,
            TreeNodes::Memory(store) => Ok(prolly::Store::get(store, hash)
                .await
                .map_err(Error::ViewTree)?
                .map(|node| node.encode())),
        }
    }
}

/// The tree of the generation the view `view` serves, from snapshot reads;
/// `None` before the view serves one.
pub async fn served_tree(
    headstore: &NamespaceView,
    datastore: &NamespaceView,
    view: u32,
) -> Result<Option<ServedTree>> {
    let Some(bytes) = headstore
        .get_parts(&ViewGenerationKey::new(view).bytes(), &[])
        .await?
    else {
        return Ok(None);
    };
    let Some(generation) = GenerationRecord::decode(&bytes)?.serving else {
        return Ok(None);
    };
    match persisted_root(headstore, view, generation.id).await? {
        PersistedRoot::Kept(root) => Ok(Some(ServedTree {
            generation,
            root,
            nodes: TreeNodes::Persisted,
        })),
        PersistedRoot::None => {
            let (store, tree) = build_in_memory(datastore, view, generation.id).await?;
            Ok(Some(ServedTree {
                generation,
                root: tree.root(),
                nodes: TreeNodes::Memory(store),
            }))
        }
    }
}

/// The tree of the positions of `generation`, its nodes put into `store`.
async fn build<S>(
    datastore: &NamespaceView,
    view: u32,
    generation: u64,
    validated: bool,
    store: &mut S,
) -> Result<Tree>
where
    S: prolly::Store,
{
    let opts = IterOptions::new()
        .with_prefix(ViewPositionKey::generation_prefix(view, generation))
        .with_validation(validated);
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

/// Makes the generations of the view `view` that hold output of its active
/// definition `version_id` keep a tree or not as `storage` says: when that
/// version's storage changes between the two stored variants, and when it is
/// activated, as it may have changed while it was inactive. Each such
/// generation the record names, serving or building, gets its tree built from
/// its positions or its root key removed. Nothing is rebuilt and no query
/// result changes.
pub async fn change_storage(
    headstore: &NamespaceView,
    datastore: &NamespaceView,
    view: u32,
    version_id: &str,
    storage: schema::ViewStorage,
) -> Result<()> {
    let record = crate::generation::read_record(headstore, view).await?;
    let own = [record.serving, record.building]
        .into_iter()
        .flatten()
        .filter(|generation| generation.version_id == version_id);
    for generation in own {
        let kept = persisted_root(headstore, view, generation.id).await? != PersistedRoot::None;
        match storage {
            schema::ViewStorage::Materialized if !kept => {
                persist(headstore, datastore, view, generation.id).await?
            }
            schema::ViewStorage::MaterializedPerPull if kept => {
                super::root_key::delete_root(headstore, view, generation.id).await?
            }
            _ => {}
        }
    }
    Ok(())
}
