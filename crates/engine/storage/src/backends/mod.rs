//! Storage backends.
//!
//! There is one: regolith. It is the only store on every target DefraDB
//! runs on, so there is nothing here to select between and no feature
//! flag to get wrong.

pub(crate) mod shared;

pub mod regolith;

// Public rather than `cfg(test)`: the suite is the backend contract, and an
// integration test links the library without its test cfg, through the
// `test-suite` feature. Gated off wasm because it drives concurrent
// transactions from worker tasks.
#[cfg(all(not(target_arch = "wasm32"), any(test, feature = "test-suite")))]
pub mod test_suite;

#[cfg(not(target_arch = "wasm32"))]
pub use regolith::start_pool;
#[cfg(not(target_arch = "wasm32"))]
pub use regolith::{
    restore_store_backup, Compaction, CompactionCounts, CompactionWatch, CountsReached,
    ListedStoreBackup, Resume, StoreBackup, StoreBackupError, StoreBackupTurn, StoreBackups,
    STORE_RESTORE_MARKER,
};
pub use regolith::{
    with_worker_io, MemoryBudget, RegolithStore, RegolithStoreOptions, RegolithTxn, StoreProfile,
    StoreTuning, WorkerIo, MIN_STORE_MEMORY_BUDGET,
};
pub use shared::{DurabilityMode, TransactionStatsHandle, TransactionStatsSnapshot};
