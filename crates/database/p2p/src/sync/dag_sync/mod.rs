//! DAG synchronization using block sync.
//!
//! This module provides DAG sync capabilities that mirror Go DefraDB's `syncDAG`
//! pattern. When a block is received via PushLog, this module:
//! 1. Stores the block in the local blockstore
//! 2. Extracts all links from the block
//! 3. Fetches missing linked blocks via block sync
//! 4. Recursively syncs linked blocks
//!
//! # Go Implementation Reference
//!
//! Go's `syncDAG` in `internal/db/p2p/sync_dag.go`:
//! - Uses a LinkSystem for IPLD storage
//! - Recursively loads all linked blocks
//! - Concurrent fetching with context cancellation
//!
//! # Example
//!
//! ```ignore
//! use p2p::sync::DagSync;
//!
//! let dag_sync = DagSync::new(peer_state);
//!
//! // When receiving a PushLog message with a block:
//! let plan = dag_sync.prepare_sync(block_cid, &links, |cid| local.has(cid)).await?;
//! if let SyncPlan::NeedsFetch(fetch) = plan {
//!     // Start block sync for missing blocks
//!     let providers = fetch.providers().iter().cloned().map(PeerId::new).collect();
//!     let query_id = transport.sync_blocks(fetch.root(), providers, fetch.missing().to_vec()).await?;
//! }
//! ```

mod config;
mod plan;
mod state;
mod sync;

pub use config::DagSyncConfig;
pub use plan::{NeedsFetchData, SyncPlan};
pub use state::DagSyncState;
pub use sync::DagSync;
