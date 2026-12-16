use std::sync::{Arc, Weak};

use bytes::Bytes;
use cid::Cid;
use defra_core::block::Block;
use defra_core::thread_bounds::MaybeSendSync;
use storage::corekv::Store;

use crate::database::spawn::spawn_task;
use crate::merge::merge_handler::DbMergeHandler;

/// Told about each composite a local write commits, so composites deferred
/// awaiting what the write created are released.
///
/// Waiters are otherwise released only from the merge path, which a local
/// write bypasses: a composite awaiting a document this node then creates
/// itself would wait for a peer to replay it or for the replication retry
/// clock.
pub trait LocalCommitRelease: MaybeSendSync {
    /// `cid` and `block_data` are the composite the write committed.
    ///
    /// Called in commit-receipt order from the ordered event dispatch, which
    /// must not wait, so the re-drive this triggers runs off the caller's task.
    fn committed(&self, cid: Cid, block_data: Bytes);

    /// `version_id` was activated locally (patch or `SetActiveCollectionVersion`).
    /// Composites deferred awaiting that version are released and re-driven off
    /// the caller's task.
    fn version_activated(&self, _version_id: String) {}

    /// A commit changed the verdicts of `doc_id`, a document under a policy,
    /// so that a block of it left waiting or the blocks that count changed.
    /// What waits on it (blocks built on its first block, a peer's chunks of
    /// it) is released and re-driven off the caller's task.
    fn document_judged(&self, _doc_id: String) {}
}

/// [`LocalCommitRelease`] backed by the node's merge handler, which owns the
/// deferred index. Held weakly: the handler holds the database that holds this.
pub(crate) struct HandlerRelease<S, B>
where
    S: Store,
    B: blockstore::Blockstore,
{
    handler: Weak<DbMergeHandler<S, B>>,
}

impl<S, B> LocalCommitRelease for HandlerRelease<S, B>
where
    S: Store + 'static,
    B: blockstore::Blockstore + MaybeSendSync + 'static,
{
    fn committed(&self, cid: Cid, block_data: Bytes) {
        let Some(handler) = self.handler.upgrade() else {
            return;
        };
        if !handler.deferred.has_waiters() {
            return;
        }
        let pool = handler.db.pool().cloned();
        spawn_task(pool.as_ref(), "db::local_commit_redrive", async move {
            let block = Block::from_dag_cbor(&block_data).ok();
            handler.release_merged_composite(&cid, block.as_ref()).await;
            handler.redrive_deferred().await;
        });
    }

    fn version_activated(&self, version_id: String) {
        let Some(handler) = self.handler.upgrade() else {
            return;
        };
        if !handler.deferred.has_waiters() {
            return;
        }
        let pool = handler.db.pool().cloned();
        spawn_task(pool.as_ref(), "db::version_activated_redrive", async move {
            handler.release_collection_version(&version_id);
            handler.redrive_deferred().await;
        });
    }

    fn document_judged(&self, doc_id: String) {
        let Some(handler) = self.handler.upgrade() else {
            return;
        };
        if !handler.deferred.has_waiters() {
            return;
        }
        let pool = handler.db.pool().cloned();
        spawn_task(pool.as_ref(), "db::document_judged_redrive", async move {
            handler.release_judged_document(doc_id).await;
        });
    }
}

impl<S, B> DbMergeHandler<S, B>
where
    S: Store + 'static,
    B: blockstore::Blockstore + MaybeSendSync + 'static,
{
    /// Release deferred composites awaiting what this node's own writes
    /// create, not only what merges into it.
    pub fn install_local_commit_release(self: &Arc<Self>) {
        self.db().set_local_commit_release(Arc::new(HandlerRelease {
            handler: Arc::downgrade(self),
        }));
    }
}
