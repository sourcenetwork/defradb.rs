/// Storage subsystem for DefraDB.rs
///
/// This crate provides the complete storage layer for DefraDB, including:
/// - CoreKV abstraction layer for key-value operations
/// - Multiple backend implementations (Memory, Redb)
/// - MVCC transactions with snapshot isolation
/// - Six specialized stores with namespace isolation (plus RootStore foundation)
/// - 33 key types for hierarchical organization across 6 stores
/// - Chunking support for large values (>1MB, up to 256MB)
/// - Merge tracking for CRDT operations
///
/// # Architecture
///
/// ```text
/// Application Layer
///     ↓
/// Multistore (6 specialized stores + RootStore)
///     ├── RootStore (foundation, no namespace)
///     ├── Datastore (documents)
///     ├── Blockstore (IPLD blocks)
///     ├── Headstore (document heads)
///     ├── Systemstore (metadata)
///     ├── Peerstore (P2P info)
///     └── Encstore (encrypted blocks)
///     ↓
/// CoreKV Abstraction Layer
///     ├── Reader, Writer, ReaderWriter
///     ├── Store, Txn, TxnStore
///     └── Iterator with filtering
///     ↓
/// Backend Implementation
///     ├── RegolithStore (testing, WASM)
///     └── RedbStore (production, native only)
/// ```
///
/// # Quick Start
///
/// ```ignore
/// use storage::RegolithStore;
/// use storage::corekv::{Store, Reader, Writer};
///
/// // Create a store
/// let store = RegolithStore::in_memory().unwrap();
///
/// // Create a transaction
/// let mut txn = store.new_txn(false).await?;
///
/// // Write data
/// txn.set(b"key", b"value").await?;
///
/// // Commit
/// txn.commit().await?;
///
/// // Read back
/// let txn = store.new_txn(true).await?;
/// let value = txn.get(b"key").await?;
/// assert_eq!(value, Some(Bytes::from_static(b"value")));
/// ```
///
/// # Feature Status
///
/// ## Phase 1: CoreKV Foundation ✅ (Complete)
/// - CoreKV trait hierarchy
/// - Memory backend (WASM-compatible)
/// - Redb backend (native platforms only)
/// - Iterators with filtering
/// - Transaction callbacks
///
/// ## Phase 2: Key Hierarchy ✅ (Complete)
/// - 33 key types across 6 stores
/// - Key encoding/decoding with CockroachDB-style varint
/// - Hierarchical organization with prefixes
///
/// ## Phase 3: Store Implementations ⚠️ (Implementation Complete, Tests Pending)
/// - Namespace isolation ✅
/// - RootStore foundation ✅
/// - Datastore with automatic chunking (>1MB) ✅
/// - Blockstore with merge tracking for CRDTs ✅
/// - Headstore, Systemstore, Peerstore ✅
/// - Multistore coordinator ✅
/// - Transaction downcasting support ✅
/// - Note: Store-specific tests need updates for transaction wrapper pattern
///
/// ## Phase 4: Transaction System (Pending)
/// - DefraDB transaction wrapper
/// - Context propagation
/// - Explicit vs implicit transactions
///
/// ## Phase 5: Integration & Testing (Pending)
/// - Integration tests
/// - Performance benchmarks
/// - Compatibility tests
///
/// ## Phase 6: Documentation (Pending)
/// - Examples
/// - API documentation
/// - Architecture guides
pub mod backends;
pub mod corekv;
pub mod dyn_store;
pub mod encoding;
pub mod field_value;
pub mod keys;
pub mod namespace;

pub mod index;
pub mod stores;
#[cfg(all(feature = "testing", not(target_arch = "wasm32")))]
pub mod testing;
#[cfg(not(target_arch = "wasm32"))]
mod wipe;
#[cfg(not(target_arch = "wasm32"))]
pub use wipe::{check as check_wipe, wipe, WipeTarget};

// See #19 for transaction wrapper module

// Re-export commonly used types for convenience.
#[cfg(not(target_arch = "wasm32"))]
pub use backends::start_pool;
#[cfg(not(target_arch = "wasm32"))]
pub use backends::{
    restore_store_backup, Compaction, CompactionCounts, CompactionWatch, CountsReached,
    ListedStoreBackup, Resume, StoreBackup, StoreBackupError, StoreBackupTurn, StoreBackups,
    STORE_RESTORE_MARKER,
};
pub use backends::{
    with_worker_io, MemoryBudget, RegolithStore, RegolithStoreOptions, StoreProfile, StoreTuning,
    WorkerIo, MIN_STORE_MEMORY_BUDGET,
};
pub use corekv::{
    Error, IterOptions, Iterator, KvPair, Reader, ReaderWriter, Result, Store, Txn, Writer,
};
pub use crdt::Crdts;
pub use dyn_store::DynStore;

pub use backends::{TransactionStatsHandle, TransactionStatsSnapshot};

/// The store's merge operator and the operands it folds, kept with the
/// regolith adapter that installs it.
pub use backends::regolith::merge;
pub mod vector;
