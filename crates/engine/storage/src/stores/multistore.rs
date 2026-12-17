#![cfg_attr(target_arch = "wasm32", allow(clippy::arc_with_non_send_sync))]

/// Multistore - Coordinator for all specialized stores
///
/// The Multistore provides a unified interface to access all 7 specialized stores:
/// - RootStore: Foundation store without namespacing
/// - Datastore: Document and collection data with chunking
/// - Blockstore: IPLD blocks with merge tracking
/// - Headstore: Merkle tree heads and definitions
/// - Systemstore: Metadata and configuration
/// - Peerstore: Peer and replication metadata
/// - Encstore: Encrypted blocks (uses blockstore implementation)
use crate::backends::RegolithStore;
use crate::corekv::{Result, Store};
use crate::dyn_store::DynStore;
use crate::stores::{
    blockstore::Blockstore, datastore::Datastore, headstore::Headstore, peerstore::Peerstore,
    rootstore::RootStore, systemstore::Systemstore,
};
use std::sync::Arc;

/// Multistore coordinates access to all specialized stores
pub struct Multistore {
    /// Root store (no namespace)
    pub root: RootStore,
    /// Datastore (namespace 'd')
    pub datastore: Datastore,
    /// Blockstore (namespace 'b')
    pub blockstore: Blockstore,
    /// Headstore (namespace 'h')
    pub headstore: Headstore,
    /// Systemstore (namespace 's')
    pub systemstore: Systemstore,
    /// Peerstore (namespace 'p')
    pub peerstore: Peerstore,
    /// Encstore (namespace 'e') - uses blockstore implementation
    pub encstore: Blockstore,

    /// Underlying store reference
    store: DynStore,
}

impl Multistore {
    /// Create a new Multistore
    pub fn new<S>(store: Arc<S>) -> Self
    where
        S: Store + 'static,
    {
        let dyn_store = Arc::new(DynStore::from_arc(store));
        Self {
            root: RootStore::new(Arc::clone(&dyn_store)),
            datastore: Datastore::new(Arc::clone(&dyn_store)),
            blockstore: Blockstore::new(Arc::clone(&dyn_store), false),
            headstore: Headstore::new(Arc::clone(&dyn_store)),
            systemstore: Systemstore::new(Arc::clone(&dyn_store)),
            peerstore: Peerstore::new(Arc::clone(&dyn_store)),
            encstore: Blockstore::new_with_namespace(
                Arc::clone(&dyn_store),
                false,
                crate::namespace::Namespace::Encstore,
            ),
            store: (*dyn_store).clone(),
        }
    }

    /// Close all stores
    pub async fn close(&self) -> Result<()> {
        self.store.close().await
    }

    /// Open a multistore that never touches a filesystem.
    pub fn new_memory() -> Result<Self> {
        Ok(Self::new(Arc::new(RegolithStore::in_memory()?)))
    }

    /// Open a multistore at `path`.
    pub fn open(path: impl AsRef<std::path::Path>) -> Result<Self> {
        Ok(Self::new(Arc::new(RegolithStore::open(path)?)))
    }
}

/// An in-memory multistore, for tests and for a node that is
/// deliberately ephemeral.
pub type MemoryMultistore = Multistore;

/// A multistore on a persistent regolith database.
pub type PersistentMultistore = Multistore;

// Tests extracted to crates/engine/storage/tests/integration/multistore_tests.rs
