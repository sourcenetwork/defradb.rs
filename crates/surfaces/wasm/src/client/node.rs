//! What a browser node is made of beside its database: its identity and
//! store, its document ACP, the merge handler a peer's blocks go through,
//! and the background work a native node runs on its pool.

use std::sync::Arc;

use blockstore::DefraBlockstore;
use db::merge::governance::{RedrivenMerge, RedrivenMergeSink};
use db::merge::merge_handler::DbMergeHandler;
use db::merge::AcpMergeHandler;
use db::DB;
use defra_core::signing::IdentityHold;
use storage::RegolithStore;

use crate::bindings::ClientConfig;
use crate::error::{Result, WasmError};
use crate::identity::ClientIdentity;

/// The node's blockstore in P2P mode: a block put there stays unmerged until
/// a merge discharges it, so the sweep finds what waits.
pub(super) type Blocks = DefraBlockstore<RegolithStore>;

/// The merge handler a peer's blocks go through.
pub(super) type Merge = DbMergeHandler<RegolithStore, Blocks>;

/// The node's own identity, and its hold on the key in the signing store,
/// given back when the client goes.
pub(super) struct NodeIdentity {
    pub(super) key: ClientIdentity,
    _hold: IdentityHold,
}

impl NodeIdentity {
    pub(super) fn from_config(config: &ClientConfig) -> Result<Option<Self>> {
        let Some(private_key) = config.node_key.as_deref() else {
            return Ok(None);
        };
        let key = ClientIdentity::from_private_key(
            private_key,
            config.node_key_type.as_deref().unwrap_or("ed25519"),
        )?;
        let hold = IdentityHold::new(key.did(), key.signing_config())
            .map_err(|error| WasmError::Identity(error.to_string()))?;
        Ok(Some(Self { key, _hold: hold }))
    }
}

/// The store `config` names: in memory, or in OPFS.
pub(super) async fn open_store(config: &ClientConfig) -> Result<RegolithStore> {
    match config.store.as_deref() {
        Some("memory") => RegolithStore::in_memory()
            .map_err(|e| WasmError::Storage(format!("Failed to open store: {e}"))),
        Some(other) => Err(WasmError::InvalidArgument(format!(
            "unsupported store '{other}': expected 'memory', or no store for the origin-private filesystem"
        ))),
        None => {
            let db_name = config.db_name.as_deref().unwrap_or("defradb");
            RegolithStore::open_opfs_with(db_name, config.require_sync_handles)
                .await
                .map_err(|e| WasmError::Storage(format!("Failed to open store: {}", e)))
        }
    }
}

/// Install on `db` the document ACP and DAC policies a native node installs,
/// both over the node's own store.
#[allow(clippy::arc_with_non_send_sync)]
pub(super) fn install_acp(db: &DB<RegolithStore>) -> Arc<dyn acp::DocumentACP> {
    let zanzibar = Arc::new(acp::PersistentZanzibarStore::from_store(Arc::clone(
        db.store(),
    )));
    let document_acp: Arc<dyn acp::DocumentACP> =
        Arc::new(acp::ZanzibarDocumentACP::new(Arc::clone(&zanzibar)));
    db.set_document_acp(Arc::clone(&document_acp));
    let zanzibar: Arc<dyn acp::ZanzibarStore> = zanzibar;
    db.set_dac_policies(Arc::new(db::DacPolicies::local(zanzibar)));
    document_acp
}

/// The merge handler a native node's replication stack builds: its ACP hook
/// installed, what a local commit judges released through it, and a
/// re-driven merge marked merged as the replication layer marks it.
#[allow(clippy::arc_with_non_send_sync)]
pub(super) fn merge_handler(
    db: &Arc<DB<RegolithStore>>,
    document_acp: &Arc<dyn acp::DocumentACP>,
) -> Arc<Merge> {
    let blockstore = Arc::new(DefraBlockstore::new(Arc::clone(db.store()), true));
    let merge = Arc::new(DbMergeHandler::new(Arc::clone(db), Arc::clone(&blockstore)));
    drop(AcpMergeHandler::new(Arc::clone(&merge)).with_document_acp(Arc::clone(document_acp)));
    merge.install_local_commit_release();
    merge.set_redriven_merge_sink(Arc::new(MarkMerged { blockstore }));
    merge
}

/// Run the sweep that re-drives what the in-memory index of waiting blocks
/// lost, every [`db::merge::governance::SWEEP_INTERVAL`], until aborted.
pub(super) fn start_sweep(merge: &Arc<Merge>) -> futures::future::AbortHandle {
    let merge = Arc::downgrade(merge);
    let (handle, registration) = futures::future::AbortHandle::new_pair();
    let every = db::merge::governance::SWEEP_INTERVAL;
    let sweep = async move {
        loop {
            let Some(merge) = merge.upgrade() else {
                return;
            };
            merge.sweep_unmerged_governed().await;
            drop(merge);
            gloo_timers::future::TimeoutFuture::new(
                u32::try_from(every.as_millis()).unwrap_or(u32::MAX),
            )
            .await;
        }
    };
    wasm_bindgen_futures::spawn_local(async move {
        let _ = futures::future::Abortable::new(sweep, registration).await;
    });
    handle
}

/// A re-driven merge has no replicators to go to here: it is only marked
/// merged, which discharges it from the sweep.
struct MarkMerged {
    blockstore: Arc<Blocks>,
}

#[async_trait::async_trait(?Send)]
impl RedrivenMergeSink for MarkMerged {
    async fn forward(&self, merged: RedrivenMerge) {
        use blockstore::Blockstore as _;
        if let Err(error) = self.blockstore.mark_as_merged(&merged.cid).await {
            web_sys::console::warn_1(
                &format!("re-driven merge {} not marked merged: {error}", merged.cid).into(),
            );
        }
    }
}
