//! regolith-backed storage: the one backend, on every target.
//!
//! The store implements the regolith traits its use of the engine calls for,
//! each in its own module with its contract tests: the key classifier
//! (`classifier`) and the prefix extractor (`prefix`), both read from one
//! table of key families (`families`); the merge operator (`merge`); the
//! arrival journal's log layout (`log_layout`); the event listener
//! (`listener`); the transaction hooks (`hooks`); and the at-rest key provider
//! (`encryption`). Every open installs the same set (`config`).
//!
//! # No compaction filter
//!
//! A compaction filter decides on one entry at a time, from its key and value
//! alone, and nothing the store keeps can be dropped on that evidence:
//!
//! - a head set is one value that regolith folds with the merge operator
//!   (`merge::head_set`); no entry of it is dropped by a filter, because
//!   whether a name is still needed depends on the writes that follow it;
//! - nothing the store keeps expires by time alone. A pending DAG record
//!   carries its replay authorization's expiry, yet it leaves only when its
//!   root is merged or quarantined; downsample retention is cut from the
//!   collection's policy and its downsample target's window, both in other
//!   keys;
//! - a document part's tombstone carries the priority a late merge is ordered
//!   against, and an index entry, a block, an ACP tuple and a guard each
//!   decide something until another key says otherwise.
//!
//! A filter that dropped any of them would change what a reader or a later
//! merge sees, which compaction must never do, so the store installs none.

mod abort_watch;
#[cfg(not(target_arch = "wasm32"))]
mod backups;
mod classifier;
#[cfg(not(target_arch = "wasm32"))]
mod compaction;
mod config;
mod encryption;
mod event_order;
mod families;
#[cfg(not(target_arch = "wasm32"))]
mod foreign;
mod handle;
mod hooks;
pub(crate) mod iterator;
mod listener;
mod log_layout;
pub mod merge;
mod post_commit;
mod prefix;
mod retry;
#[cfg(not(target_arch = "wasm32"))]
mod rewrite;
mod slots;
mod store;
mod transaction;
mod tuning;
mod worker_io;

#[cfg(not(target_arch = "wasm32"))]
pub use backups::{
    restore as restore_store_backup, ListedStoreBackup, StoreBackup, StoreBackupError,
    StoreBackupTurn, StoreBackups, RESTORING as STORE_RESTORE_MARKER,
};
#[cfg(not(target_arch = "wasm32"))]
pub use compaction::{Compaction, CompactionCounts, CompactionWatch, CountsReached, Resume};
pub use config::RegolithStoreOptions;
pub use store::RegolithStore;
pub use transaction::RegolithTxn;
pub use tuning::{MemoryBudget, StoreProfile, StoreTuning, MIN_STORE_MEMORY_BUDGET};
#[cfg(not(target_arch = "wasm32"))]
pub use worker_io::start_pool;
pub use worker_io::{with_worker_io, WorkerIo};

/// Retain the engine operation without flattening an I/O cause into text.
fn engine_failure(action: impl std::fmt::Display, error: regolith::Error) -> crate::corekv::Error {
    use crate::corekv::{Error, IoFailure};

    match error {
        regolith::Error::Io(cause) => Error::Io(IoFailure::from(cause).with_context(action)),
        regolith::Error::WalLatched { source } => {
            Error::WalLatched(IoFailure::from(source).with_context(action))
        }
        other => Error::Backend(format!("{action}: {other}")),
    }
}
