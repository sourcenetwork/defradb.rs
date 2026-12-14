//! Factory functions for creating NAC managers.

use std::sync::Arc;

use acp::MemoryZanzibarStore;

#[cfg(not(target_arch = "wasm32"))]
use acp::PersistentZanzibarStore;
#[cfg(not(target_arch = "wasm32"))]
use storage::RegolithStore;

#[cfg(not(target_arch = "wasm32"))]
use crate::nac::error::Error;

use super::{NacConfig, NacManager};

/// Create an in-memory NAC manager for testing.
///
/// The store is a single-writer fixture with no transaction of its own: with
/// NAC enabled, a collection add through this manager cannot record its owner
/// in the creating transaction, so it fails loudly rather than commit outside
/// it. With NAC not enabled an add records no owner and a delete has no
/// relation to clear, so both run. Tests of collection ownership build a
/// bound manager instead.
pub fn create_memory_nac_manager(config: NacConfig) -> NacManager<MemoryZanzibarStore> {
    let store = Arc::new(MemoryZanzibarStore::new());
    NacManager::new(store, config)
}

/// Create a persistent NAC manager.
///
/// The NAC data is stored in a separate directory (`local_node_acp/`) under the data path.
///
/// The store is separate from the database's, so the manager is unbound: with
/// NAC enabled, a collection add by a named DID cannot record its owner in the
/// creating transaction and fails with a typed error rather than commit
/// outside it. A node that adds collections with NAC on builds its manager
/// over the database's own store with `NacManager::new_bound`, as
/// `defradb start` does.
#[cfg(not(target_arch = "wasm32"))]
pub fn create_persistent_nac_manager(
    data_path: &std::path::Path,
) -> crate::Result<NacManager<PersistentZanzibarStore<RegolithStore>>> {
    let nac_path = data_path.join("local_node_acp");
    std::fs::create_dir_all(&nac_path)
        .map_err(|e| Error::Other(format!("failed to create NAC data directory: {}", e)))?;

    let db_path = nac_path.join("nac.db");
    let store = PersistentZanzibarStore::open(&db_path)
        .map_err(|e| Error::Acp(format!("failed to open NAC store: {}", e)))?;

    Ok(NacManager::new(
        Arc::new(store),
        NacConfig::default().with_data_path(nac_path.display().to_string()),
    ))
}
