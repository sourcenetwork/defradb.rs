//! A peer's chunk of a parent under a policy this node judges with its
//! relationship log waits, as a document block waits for what it pins: for
//! its parent to count (`chunk_signer`), and for an operation that lets its
//! signer update the parent. Nothing about a chunk is decided for good at
//! arrival, since an operation that arrives later can change it.

use super::composite::CompositeMergePreparation;
use super::*;
use crate::merge::governance::{Deferral, WaitKey};

/// Why a chunk waits for the operation that lets its signer update the
/// parent.
pub(super) const SIGNER_WAITS: &str = "the chunk's signer may not update its parent here yet";

impl<S, B> DbMergeHandler<S, B>
where
    S: Store,
    B: blockstore::Blockstore,
{
    /// Under a policy this node judges, a chunk whose signer may not update
    /// its parent in the log as this node holds it waits, as a document block
    /// waits for the operations it pins: the grant that lets its signer write
    /// may arrive later. It is re-driven when the parent's valid blocks
    /// change, and by the sweep. The merge's transaction checks again.
    pub(super) async fn wait_for_signer_standing(
        &self,
        cid: &Cid,
        block: &Block,
        metadata: &BlockMetadata<'_>,
        doc_id: &str,
        parent: &Collection,
        parent_id: &str,
    ) -> std::result::Result<Option<CompositeMergePreparation>, MergeError> {
        if self
            .signer_may_update(cid, block, parent, parent_id)
            .await?
        {
            return Ok(None);
        }
        let awaited = WaitKey::Document(parent_id.to_owned());
        self.index_deferred(
            cid,
            doc_id,
            metadata,
            Deferral::Awaiting(vec![awaited.clone()]),
        );
        // The parent may have changed, and released its waiters, before the
        // chunk was indexed: then the chunk re-drives itself.
        if self
            .signer_may_update(cid, block, parent, parent_id)
            .await?
        {
            self.deferred.release([awaited]);
        }
        self.db
            .access_waits
            .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        Ok(Some(CompositeMergePreparation::Complete(
            MergeOutcome::retryable_skip(SIGNER_WAITS),
        )))
    }

    /// Whether the signer of the chunk `block` may update `parent_id`, read
    /// at a snapshot that only decides whether the chunk waits.
    async fn signer_may_update(
        &self,
        cid: &Cid,
        block: &Block,
        parent: &Collection,
        parent_id: &str,
    ) -> std::result::Result<bool, MergeError> {
        let txn = self.db.new_txn(true).await.map_err(MergeError::Database)?;
        let view = txn
            .systemstore()
            .map_err(MergeError::Database)?
            .sibling(storage::namespace::Namespace::Acpstore);
        let refusal = self
            .check_signed_update(
                cid,
                block,
                super::chunk_signer::UPDATE_STATUS,
                parent_id,
                parent.schema(),
                Some(view),
            )
            .await;
        txn.force_discard().map_err(MergeError::Database)?;
        Ok(!matches!(refusal?, Some(MergeOutcome::Rejected { .. })))
    }
}
