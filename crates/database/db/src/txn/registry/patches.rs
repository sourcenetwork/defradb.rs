//! Collection patches inside a transaction.

use super::*;
use storage::corekv::OnCommit;

impl<S> DbTransactionRegistry<S>
where
    S: Store + 'static,
{
    /// Apply a collection patch within an existing transaction, through the
    /// same checks and writes as [`DB::patch_collection`]. The patched
    /// definitions are visible to this transaction alone until it commits,
    /// and gone if it is discarded; a patch that fails leaves nothing in it.
    /// The process-wide collection cache, the lenses the patch committed and
    /// the reindexes it owes follow the commit.
    pub async fn patch_collection_in_txn_as(
        &self,
        context: &RequestContext,
        txn_id: &str,
        patch: &str,
        migration: Option<lens::LensConfig>,
    ) -> Result<()> {
        // A later version of a collection with a policy is signed outside
        // the transaction: the statement ends asking for the signature, which
        // is made here, and runs again.
        let signatures = query::prepared::PreparedInputMemo::default();
        loop {
            let attempt = self
                .patch_attempt(context, txn_id, patch, migration.clone(), &signatures)
                .await;
            match attempt {
                Err(Error::Query(query::error::QueryError::NeedsInput(request))) => {
                    signatures
                        .answer_wave(&request, |wave| {
                            crate::write::prepare::resolve_inputs(&self.db, context, wave)
                        })
                        .await?;
                }
                outcome => return outcome,
            }
        }
    }

    /// One statement of a patch in transaction `txn_id`, signing with what
    /// `signatures` holds.
    async fn patch_attempt(
        &self,
        context: &RequestContext,
        txn_id: &str,
        patch: &str,
        migration: Option<lens::LensConfig>,
        signatures: &query::prepared::PreparedInputMemo,
    ) -> Result<()> {
        let parsed = crate::definition::patch::validate_operations(patch);
        let db = self.db.clone();
        let request = context.clone();
        let signatures = signatures.clone();
        self.in_txn(context, txn_id, move |owned| {
            Box::pin(async move {
                let raw = match parsed {
                    Ok(raw) => raw,
                    Err(error) => {
                        let txn = owned.alone()?;
                        db.check_node_access_in_txn(
                            &request,
                            txn.acpstore()?,
                            acp::nac::NodePermission::CollectionPatch,
                        )
                        .await?;
                        return Err(error);
                    }
                };
                let lens_store = owned.lens_store();
                let caches = owned.caches();
                owned.begin_operation_statement()?;
                let txn = owned.alone()?;
                let commit_token = txn.commit_token();
                let patched = db
                    .patch_collection_with_txn(
                        txn,
                        &request,
                        &raw,
                        migration,
                        lens_store,
                        None,
                        &signatures,
                    )
                    .await;
                let prepared = patched.and_then(|patched| {
                    crate::definition::patch::forget_cached_collections(txn);
                    // The patch changed what this transaction's fetchers derived
                    // from its schema.
                    caches.invalidate();
                    txn.on_commit(OnCommit::Async(Box::new(move || {
                        Box::pin(async move {
                            let commit = commit_token.load_clone();
                            if let Some(commit) = &commit {
                                commit.landed();
                            }
                            db.after_patch(patched, commit).await;
                        })
                    })))?;
                    Ok(())
                });
                finish_statement(owned, prepared)
            })
        })
        .await
    }
}
