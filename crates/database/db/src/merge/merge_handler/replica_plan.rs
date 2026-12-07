//! What the merge does about a frame of a collection whose replicated
//! documents this node registers with a remote provider
//! ([`crate::merge::replica`]).

use super::*;
use crate::merge::replica::ReplicaStep;

impl<S, B> DbMergeHandler<S, B>
where
    S: Store,
    B: blockstore::Blockstore,
{
    /// Plan one frame before its transaction opens. A genesis is judged by
    /// the DID its own signature verifies to; a signature that does not
    /// verify names nobody, and the usual gates decide. `no_owner` says the
    /// frame is a genesis that states its document has no owner: nobody
    /// registers it.
    ///
    /// A later frame of a document this node does not hold, for which the
    /// provider holds no registration, goes on to its genesis first: only
    /// the genesis says whether the document has an owner to wait for.
    pub(crate) async fn plan_replica_frame(
        &self,
        cid: &Cid,
        block: &Block,
        doc_id: &str,
        collection: &CollectionVersion,
        no_owner: bool,
    ) -> std::result::Result<ReplicaStep, MergeError> {
        let Some(hook) = self.composite_merge_hook() else {
            return Ok(ReplicaStep::Gate);
        };
        if no_owner {
            return Ok(ReplicaStep::Gate);
        }
        let is_genesis = block.heads.as_deref().is_none_or(<[Cid]>::is_empty);
        if hook.plans_replicas(collection) {
            let signer = if is_genesis {
                match self.verify_block_signature_merge(cid, block, &[]).await {
                    Ok(signer) => signer,
                    Err(error) => {
                        tracing::debug!(%cid, %error, "Genesis signature did not verify");
                        None
                    }
                }
            } else {
                None
            };
            return hook
                .plan_replica(doc_id, collection, is_genesis, signer.as_deref())
                .await
                .map_err(MergeError::from);
        }
        // The local lookup comes first: a change to a document this node
        // holds, the usual case, costs the provider nothing here.
        if !is_genesis
            && !self.holds_document(doc_id).await?
            && hook.awaits_genesis(doc_id, collection).await?
        {
            return Ok(ReplicaStep::AfterGenesis);
        }
        Ok(ReplicaStep::Gate)
    }

    /// Whether this node has merged the document's genesis.
    async fn holds_document(&self, doc_id: &str) -> std::result::Result<bool, MergeError> {
        let txn = self.db.new_txn(true).await?;
        let systemstore = txn.systemstore().map_err(MergeError::Database)?;
        Ok(crate::docid::map::get_doc_ref(&systemstore, doc_id)
            .await
            .map_err(MergeError::Database)?
            .is_some())
    }
}
