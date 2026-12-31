//! A generation's root key `h/vp/`: present only while the generation keeps
//! a tree, as one of a `Materialized` view does, holding its root node's hash, or nothing for an empty
//! tree. Every node a stored root reaches is kept by the prolly-node
//! reclaim; removing the key lets the reclaim drop the tree's nodes.

use datastore::NamespaceView;
use prolly::Hash;
use schema::{CollectionVersion, ViewStorage};
use storage::corekv::{IterOptions, Key};
use storage::keys::view::ViewTreeRootKey;
use storage::keys::CollectionKey;
use storage::stores::prolly_nodes::node_key;

use crate::error::{Error, Result};
use crate::generation::GenerationRecord;

/// What a generation's root key says.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PersistedRoot {
    /// The generation keeps no tree: it holds plain rows, as its view was
    /// stored `Dagless` when its build started.
    None,
    /// The generation keeps a tree with this root, `None` when it is empty.
    Kept(Option<Hash>),
}

/// The root key of `generation` of the view `view`, read with a validated
/// get: a decision on the whole tree, so an edit another transaction
/// commits first aborts this one.
pub async fn persisted_root(
    headstore: &NamespaceView,
    view: u32,
    generation: u64,
) -> Result<PersistedRoot> {
    let key = ViewTreeRootKey::new(view, generation);
    match headstore.get(&key.bytes()).await? {
        None => Ok(PersistedRoot::None),
        Some(bytes) => decode(&key, &bytes).map(PersistedRoot::Kept),
    }
}

/// Whether the view `view` serves its output in the form `storage`, a stored
/// one, asks for: with a tree under `Materialized`, as plain rows without one
/// under `Dagless` (`ViewGeneration`'s `Formed`). True when it serves nothing.
pub async fn serves_form(
    headstore: &NamespaceView,
    view: u32,
    record: &GenerationRecord,
    storage: ViewStorage,
) -> Result<bool> {
    let Some(serving) = &record.serving else {
        return Ok(true);
    };
    let root = persisted_root(headstore, view, serving.id).await?;
    Ok((root != PersistedRoot::None) == (storage == ViewStorage::Materialized))
}

/// Starts `generation`'s tree, empty, when its view is stored
/// `Materialized`; any other generation keeps none. Called with the build
/// that fills the generation, in its first transaction.
pub async fn start(
    headstore: &NamespaceView,
    view: u32,
    generation: u64,
    storage: ViewStorage,
) -> Result<()> {
    if storage == ViewStorage::Materialized {
        write_root(headstore, view, generation, None).await?;
    }
    Ok(())
}

/// [`start`] for a build that was asked for in an earlier transaction, under
/// the storage `view`'s definition has now: a patch may have changed it since
/// `view` was read. The definition is read with a validated get, so a patch
/// that commits first aborts this transaction, and one that commits later
/// finds the generation recorded and abandons its build. A definition
/// deleted since is left to the build's query, which fails with why.
pub async fn start_active(
    headstore: &NamespaceView,
    systemstore: &NamespaceView,
    view: &CollectionVersion,
    generation: u64,
) -> Result<()> {
    let stored = systemstore
        .get(&CollectionKey::new(&view.version_id).bytes())
        .await?;
    let storage = match stored {
        Some(stored) => {
            serde_json::from_slice::<CollectionVersion>(&stored)
                .map_err(|source| Error::CorruptDefinition {
                    version_id: view.version_id.clone(),
                    source,
                })?
                .view_storage
        }
        None => view.view_storage,
    };
    start(headstore, view.root_id, generation, storage).await
}

/// Removes the root key of every generation of the view `view`, so the
/// reclaim drops their nodes.
pub async fn drop_trees(headstore: &NamespaceView, view: u32) -> Result<()> {
    let opts = IterOptions::new()
        .with_prefix(ViewTreeRootKey::view_prefix(view))
        .with_keys_only(true);
    let mut iter = headstore.iterator(opts).await?;
    let mut keys = Vec::new();
    while let Some(pair) = iter.next().await? {
        keys.push(pair.key.to_vec());
    }
    iter.close().await?;
    for key in keys {
        headstore.delete(&key).await?;
    }
    Ok(())
}

/// The encoding of the persisted node `hash` names, if the store holds it.
pub async fn read_node(headstore: &NamespaceView, hash: &Hash) -> Result<Option<Vec<u8>>> {
    Ok(headstore
        .root_get(&node_key(hash))
        .await?
        .map(|bytes| bytes.to_vec()))
}

/// Sets `generation`'s root key to `root`.
pub(crate) async fn write_root(
    headstore: &NamespaceView,
    view: u32,
    generation: u64,
    root: Option<Hash>,
) -> Result<()> {
    let value = root.map(|root| root.0.to_vec()).unwrap_or_default();
    headstore
        .set(&ViewTreeRootKey::new(view, generation).bytes(), &value)
        .await?;
    Ok(())
}

fn decode(key: &ViewTreeRootKey, bytes: &[u8]) -> Result<Option<Hash>> {
    if bytes.is_empty() {
        return Ok(None);
    }
    Hash::from_slice(bytes)
        .map(Some)
        .map_err(|_| Error::CorruptTreeRoot(key.to_string()))
}
