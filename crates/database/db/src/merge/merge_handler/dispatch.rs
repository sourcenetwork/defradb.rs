use async_trait::async_trait;
use blockstore::Blockstore as _;
use cid::Cid;
use defra_core::block::Block;
use defra_core::merge::{
    BlockMetadata, ExplicitReplayAuthorization, MergeBlock, MergeErrorDisposition, MergeHandler,
    MergeOutcome, RecoveredBlockMetadata,
};
use storage::corekv::{OnCommit, Store};

use super::{cid_set, DbMergeHandler, MergeError};
use crate::merge::governance::{RedrivenMerge, REDRIVE_BUDGET};
use kovan_queue::seg_queue::SegQueue;
use std::sync::Arc;

#[cfg(test)]
#[path = "../../../tests/merge/dispatch_retry.rs"]
mod retry_tests;

struct MergeRetryAttempt {
    handler: DbMergeHandler,
    cid: Cid,
    block_data: Vec<u8>,
    doc_id: Option<String>,
    collection_id: Option<String>,
    creator: Option<String>,
    sender_peer: Option<String>,
    is_explicit_replicator: bool,
    authorization: Option<ExplicitReplayAuthorization>,
    is_recovery: bool,
    is_schema_block: bool,
    is_embedded_type: bool,
    is_restore: bool,
    history_rejection: Option<Box<super::HistoryRejection>>,
}

impl storage::corekv::RetryAttemptFn for MergeRetryAttempt {
    fn run<'a>(
        &'a mut self,
        retry: &'a mut dyn storage::corekv::RetryTxn,
    ) -> storage::corekv::RetryAttemptFuture<'a> {
        Box::pin(async move {
            match self.run_attempt(retry).await {
                Ok(outcome) => Ok(Box::new(outcome) as storage::corekv::RetryAttemptValue),
                Err(error) => Err(storage::corekv::RetryAttemptError::Abort(Box::new(error))),
            }
        })
    }
}

impl MergeRetryAttempt {
    async fn run_attempt(
        &mut self,
        retry: &mut dyn storage::corekv::RetryTxn,
    ) -> Result<MergeOutcome, MergeError> {
        // The previous attempt's transaction is gone; its wake keys describe
        // merges that never committed.
        self.handler.clear_wakes();
        self.handler.reset_retry_dek_prefetch_request();
        let merged_composite_generation = self.handler.db.merged_composite_generation();
        let merged_collection_generation = self.handler.db.merged_collection_generation();
        let io = retry
            .begin_attempt_io()
            .map_err(|error| MergeError::Database(crate::error::Error::Storage(error)))?;
        let basic_txn =
            datastore::BasicTxn::from_retry_attempt_io(io, 0, self.handler.db.crdts().clone());
        let txn = self.handler.db.new_db_txn(basic_txn);
        // A backup import's merge is its write, on this path and the batch's
        // alike: check in this transaction that the caller may still import,
        // before reading the block, so a `backup-import` revoked mid-import
        // commits nothing after it (`defra.backup.car.import`). The refusal
        // is carried as itself: the import stops on it as it does on the
        // error a refused import gives.
        #[cfg(not(target_arch = "wasm32"))]
        if let Some(caller) = &self.handler.import_caller {
            crate::backup::allowed_in(caller, &self.handler.db, &txn)
                .await
                .map_err(MergeError::import_refused)?;
        }
        let datastore = txn.datastore()?;
        let headstore = txn.headstore()?;
        let systemstore = txn.systemstore()?;
        let batch_merged = cid_set();
        let batch_merged_collections = cid_set();
        let pending_events = SegQueue::new();
        let pending_post_commit_actions = SegQueue::new();
        let pending_field_block_finalizations = SegQueue::new();
        let metadata = BlockMetadata {
            doc_id: self.doc_id.as_deref(),
            collection_id: self.collection_id.as_deref(),
            creator: self.creator.as_deref(),
            sender_peer: self.sender_peer.as_deref(),
            is_explicit_replicator: self.is_explicit_replicator,
            explicit_replay_authorization: self.authorization.clone(),
            verified_creator: None,
            is_recovery: self.is_recovery,
            is_schema_block: self.is_schema_block,
            is_embedded_type: self.is_embedded_type,
            is_restore: self.is_restore,
        };
        let result = if let Some(rejection) = &self.history_rejection {
            self.handler
                .reject_history(
                    &systemstore,
                    &rejection.root,
                    &rejection.context,
                    &rejection.generation,
                    &rejection.reason,
                )
                .await
        } else {
            self.handler
                .process_block_in_txn(
                    &datastore,
                    &headstore,
                    &systemstore,
                    &self.cid,
                    &self.block_data,
                    &metadata,
                    &batch_merged,
                    &batch_merged_collections,
                    &pending_events,
                    &pending_post_commit_actions,
                    &pending_field_block_finalizations,
                )
                .await
        };
        drop(datastore);
        drop(headstore);
        drop(systemstore);
        let outcome = match result {
            Ok(MergeOutcome::Rejected { reason }) if self.history_rejection.is_none() => {
                let _ = txn.discard();
                return Err(MergeError::RetryRejected(reason));
            }
            Ok(outcome) => outcome,
            Err(error) => {
                let _ = txn.discard();
                return Err(error);
            }
        };

        let handler = self.handler.clone();
        let merged_composites: Vec<_> = batch_merged.keys().collect();
        let merged_collections: Vec<_> = batch_merged_collections.keys().collect();
        let mut events = Vec::with_capacity(pending_events.len());
        while let Some(event) = pending_events.pop() {
            events.push(event.message);
        }
        let actions = super::drain_post_commit_actions(&txn, &pending_post_commit_actions)?;
        let mut field_cids = Vec::new();
        while let Some(finalization) = pending_field_block_finalizations.pop() {
            field_cids.extend(finalization.cids);
        }
        field_cids.sort_unstable();
        field_cids.dedup();
        let after_commit = async move {
            handler.record_merged_composites(
                merged_composite_generation,
                merged_composites.iter().copied(),
            );
            handler.record_merged_collections(
                merged_collection_generation,
                merged_collections.iter().copied(),
            );
            for cid in &merged_composites {
                handler.release_committed_composite(cid).await;
            }
            for action in actions {
                if let Err(error) = action.run().await {
                    tracing::warn!(error = %error, "Post-commit merge action failed");
                }
            }
            handler
                .best_effort_finalize_linked_field_blocks(&field_cids)
                .await;
        };
        if events.is_empty() {
            // Deferred/schema-only outcomes may have no native writes. Their
            // follow-up work owns its own commits and needs no receipt slot.
            txn.on_commit(OnCommit::Async(Box::new(move || Box::pin(after_commit))))?;
        } else {
            txn.on_commit(OnCommit::OrderedAsync(Box::new(move || {
                Box::pin(async move {
                    after_commit.await;
                    Ok(())
                })
            })))?;
        }
        if !events.is_empty() {
            if let Some(bus) = self.handler.db.event_bus().cloned() {
                txn.on_commit(OnCommit::Ordered(Box::new(move || {
                    bus.publish_batch(events)
                })))?;
            }
        }
        let (io, callbacks) = txn.into_retry_attempt().map_err(MergeError::Database)?;
        retry
            .finish_attempt_io(io, callbacks)
            .map_err(|error| MergeError::Database(crate::error::Error::Storage(error)))?;
        Ok(outcome)
    }
}

#[cfg_attr(not(target_arch = "wasm32"), async_trait)]
#[cfg_attr(target_arch = "wasm32", async_trait(?Send))]
impl MergeHandler for DbMergeHandler {
    type Error = MergeError;

    fn error_disposition(&self, error: &Self::Error) -> MergeErrorDisposition {
        error.disposition()
    }

    async fn validate_authorization(
        &self,
        authorization: Option<&ExplicitReplayAuthorization>,
        block: &MergeBlock,
    ) -> Result<(), Self::Error> {
        self.validate_explicit_replay_authorization(authorization, block)
            .await
    }

    async fn recover_block_metadata(
        &self,
        cid: &Cid,
        block_data: &[u8],
    ) -> Result<Option<RecoveredBlockMetadata>, Self::Error> {
        self.recover_metadata_from_block(cid, block_data).await
    }

    async fn handle_block(
        &self,
        cid: &Cid,
        block_data: &[u8],
        metadata: BlockMetadata<'_>,
    ) -> Result<MergeOutcome, Self::Error> {
        let is_restore = metadata.is_restore;
        let result = self.merge_and_redrive(cid, block_data, metadata).await;
        if !is_restore && leaves_unmerged(&result) {
            self.release_from_import(std::slice::from_ref(cid)).await;
        }
        result
    }

    async fn handle_block_batch(
        &self,
        blocks: &[MergeBlock],
    ) -> Vec<Result<MergeOutcome, Self::Error>> {
        let results = self.try_batch_merge_with_split(blocks).await;
        let unmerged = blocks
            .iter()
            .zip(&results)
            .filter(|(_, result)| leaves_unmerged(result))
            .map(|(block, _)| block.cid)
            .collect::<Vec<_>>();
        self.release_from_import(&unmerged).await;
        self.redrive_deferred().await;
        results
    }
}

/// Whether a peer's merge leaves its block waiting unmerged: neither merged
/// nor skipped for good, which the receiver marks merged (an already merged
/// block among them), so only these can still carry an import's tag.
fn leaves_unmerged(result: &Result<MergeOutcome, MergeError>) -> bool {
    !matches!(
        result,
        Ok(MergeOutcome::Merged | MergeOutcome::Skipped { terminal: true, .. })
    )
}

impl DbMergeHandler {
    /// Merges one block, retrying a conflict, then re-drives what waited on
    /// it.
    pub(crate) async fn merge_and_redrive(
        &self,
        cid: &Cid,
        block_data: &[u8],
        metadata: BlockMetadata<'_>,
    ) -> Result<MergeOutcome, MergeError> {
        let result = self.merge_with_retries(cid, block_data, metadata).await;
        self.redrive_deferred().await;
        result
    }

    /// Makes the blocks a peer's merge left unmerged the peer's, should an
    /// import have stored them (`defra.backup.car.import.local`): at once
    /// when no import runs, else when the last running import ends. The
    /// governance sweep then re-drives them as any peer's block. A failure
    /// leaves them the import's, which a later peer's merge retries.
    async fn release_from_import(&self, cids: &[Cid]) {
        if cids.is_empty() {
            return;
        }
        if let Err(error) = crate::backup::release(&self.db, cids).await {
            tracing::warn!(%error, "could not hand an imported block to the peer's merge");
        }
    }

    async fn merge_with_retries(
        &self,
        cid: &Cid,
        block_data: &[u8],
        metadata: BlockMetadata<'_>,
    ) -> Result<MergeOutcome, MergeError> {
        let recovered = if metadata.is_recovery {
            self.recover_metadata_from_block(cid, block_data).await?
        } else {
            None
        };
        let doc_id = metadata
            .doc_id
            .map(str::to_owned)
            .or_else(|| recovered.as_ref().map(|value| value.doc_id.clone()));
        let collection_id = metadata
            .collection_id
            .map(str::to_owned)
            .or_else(|| recovered.as_ref().map(|value| value.collection_id.clone()));
        let creator = metadata
            .creator
            .map(str::to_owned)
            .or_else(|| recovered.as_ref().map(|value| value.creator.clone()));
        let mut retry_deks = super::retry_decryption_keys();
        #[cfg_attr(target_arch = "wasm32", allow(clippy::arc_with_non_send_sync))]
        let retry_inputs = Arc::new(query::prepared::PreparedInputMemo::default());
        let mut grant_inputs = super::grant_input::inputs();
        let mut history_mode = false;
        let mut prepare_history_keys = false;
        let mut history_rejection = None;
        let mut restore_refusal = None;
        let prefetch_requested = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let retry_metadata = BlockMetadata {
            doc_id: doc_id.as_deref(),
            collection_id: collection_id.as_deref(),
            creator: creator.as_deref(),
            sender_peer: metadata.sender_peer,
            is_explicit_replicator: metadata.is_explicit_replicator,
            explicit_replay_authorization: metadata.explicit_replay_authorization.clone(),
            verified_creator: None,
            is_recovery: metadata.is_recovery,
            is_schema_block: metadata.is_schema_block,
            is_embedded_type: metadata.is_embedded_type,
            is_restore: metadata.is_restore,
        };
        let kms_context = Self::kms_request_context(Some(&retry_metadata));
        if let Ok(block) = Block::from_dag_cbor(block_data) {
            let cids = self.merge_key_cids(&block).await;
            self.prefill_retry_keys(&kms_context, &cids, &retry_deks)
                .await;
        }
        let result = loop {
            if prepare_history_keys && history_rejection.is_none() {
                if let Ok(block) = Block::from_dag_cbor(block_data) {
                    let cids = self.history_key_cids(&block, cid).await?;
                    self.prefill_retry_keys(&kms_context, &cids, &retry_deks)
                        .await;
                }
                prepare_history_keys = false;
            }
            let mut handler = self
                .with_retry_decryption_context(
                    Arc::clone(&retry_deks),
                    Arc::clone(&prefetch_requested),
                )
                .with_retry_inputs(Arc::clone(&retry_inputs))
                .with_grant_inputs(Arc::clone(&grant_inputs))
                .with_fresh_wakes();
            handler.history_mode = history_mode;
            let attempt = MergeRetryAttempt {
                handler,
                cid: *cid,
                block_data: block_data.to_vec(),
                doc_id: doc_id.clone(),
                collection_id: collection_id.clone(),
                creator: creator.clone(),
                sender_peer: metadata.sender_peer.map(str::to_owned),
                is_explicit_replicator: metadata.is_explicit_replicator,
                authorization: metadata.explicit_replay_authorization.clone(),
                is_recovery: metadata.is_recovery,
                is_schema_block: metadata.is_schema_block,
                is_embedded_type: metadata.is_embedded_type,
                is_restore: metadata.is_restore,
                history_rejection: history_rejection.take(),
            };
            let result = self
                .db
                .store()
                .transact_retry(self.db.options().retry_options(), Box::new(attempt))
                .await;
            match result {
                Ok(value) => {
                    let outcome = value
                        .downcast::<MergeOutcome>()
                        .map(|outcome| *outcome)
                        .map_err(|_| {
                            MergeError::MergeFailed("invalid merge retry result".into())
                        })?;
                    if matches!(outcome, MergeOutcome::Yielded) && !self.single_history_turn {
                        retry_deks = super::retry_decryption_keys();
                        grant_inputs = super::grant_input::inputs();
                        prepare_history_keys = history_mode;
                        workers::yield_now().await;
                        continue;
                    }
                    break Ok(outcome);
                }
                Err(error) => match error.downcast_abort::<MergeError>() {
                    Ok(MergeError::HistoryRequired | MergeError::DepthExceeded { .. })
                        if !history_mode =>
                    {
                        history_mode = true;
                        prepare_history_keys = true;
                    }
                    Ok(MergeError::HistoryAborted(mut rejection)) => {
                        // A later turn of the same cleanup reads the rejection
                        // back from the store, without the refusal.
                        if let Some(refusal) = rejection.refusal.take() {
                            restore_refusal = Some(refusal);
                        }
                        history_rejection = Some(rejection);
                    }
                    Ok(MergeError::NeedsDecryptionKey(enc_cid)) => {
                        if retry_deks.contains_key(&enc_cid) {
                            break Err(super::repeated_key_request(&enc_cid));
                        }
                        let Some(kms) = self.kms() else {
                            break Err(MergeError::Kms(kms::Error::KeyUnavailable));
                        };
                        let resolved = async {
                            let results = kms
                                .get_keys(&kms_context, std::slice::from_ref(&enc_cid))
                                .await?;
                            let key = results
                                .wait_all()
                                .await?
                                .remove(&enc_cid)
                                .ok_or(kms::Error::KeyUnavailable)?;
                            Ok::<_, kms::Error>((enc_cid, key))
                        }
                        .await;
                        match resolved {
                            Ok((cid, key)) => {
                                retry_deks.insert(cid, zeroize::Zeroizing::new(key));
                            }
                            Err(error) => break Err(MergeError::Kms(error)),
                        }
                    }
                    Ok(MergeError::NeedsGrantInput(request)) => {
                        if let Err(error) = self.answer_grant_input(&grant_inputs, *request).await {
                            break Err(error);
                        }
                    }
                    Ok(MergeError::NeedsInput(request)) => {
                        let context = defra_core::RequestContext::default();
                        if let Err(error) = retry_inputs
                            .answer_wave(&request, |wave| {
                                crate::write::prepare::resolve_inputs(&self.db, &context, wave)
                            })
                            .await
                        {
                            break Err(MergeError::MergeFailed(error.to_string()));
                        }
                    }
                    Ok(error) => break Err(error),
                    Err(error) => {
                        break Err(MergeError::Database(crate::error::Error::Storage(
                            error.into_storage(),
                        )));
                    }
                },
            }
        };
        // Preserve sync-time warming for encrypted standalone field blocks,
        // but spawn the detached request only after the retry engine has
        // stopped invoking the attempt closure.
        if prefetch_requested.load(std::sync::atomic::Ordering::Acquire) {
            if let Ok(block) = Block::from_dag_cbor(block_data) {
                if let Some(enc_cid) = block.encryption {
                    self.spawn_dek_prefetch(enc_cid, &retry_metadata);
                }
            }
        }
        // A history the restore refused is cleaned up and rejected; the
        // import stops with the refusal itself.
        if let (Some(refusal), Ok(MergeOutcome::Rejected { .. })) = (restore_refusal, &result) {
            return Err(*refusal);
        }
        match result {
            Err(MergeError::RetryRejected(reason)) => Ok(MergeOutcome::rejected(reason)),
            Err(MergeError::DroppedChunk(reason)) => Ok(MergeOutcome::terminal_skip(reason)),
            // A restore reports a key its backup did not deliver, and a head
            // of another document, as themselves: the import stops with the
            // backup's own error.
            Err(error) if error.is_restore_refusal() => Err(error),
            Err(error) if error.disposition() == MergeErrorDisposition::Terminal => {
                Ok(MergeOutcome::rejected(error.to_string()))
            }
            other => other,
        }
    }

    /// Re-merge deferred composites whose awaited CIDs have merged, through
    /// the normal path: signatures are verified and the validator judges each
    /// one again. Bounded by [`REDRIVE_BUDGET`] per call; composites released
    /// by a re-driven merge join the same drain. A composite the database
    /// already holds but no mark covers goes to the sink too: the mark follows
    /// a successful forward, so its forward may still be owed.
    pub async fn redrive_deferred(&self) {
        let mut budget = REDRIVE_BUDGET;
        while budget > 0 {
            let Some(ready) = self.deferred.take_ready() else {
                return;
            };
            if ready.is_cancelled() {
                continue;
            }
            budget -= 1;
            let entry = &ready.block;
            let data = match self.blockstore.get(&entry.cid).await {
                Ok(Some(data)) => data,
                Ok(None) => continue,
                Err(error) => {
                    tracing::debug!(cid = %entry.cid, %error, "Deferred composite unreadable for re-drive");
                    continue;
                }
            };
            // A swept composite has no carrier, so it names no creator and no
            // sending peer; an id left empty reads as absent, not as "".
            let mut metadata = BlockMetadata::normal(
                &entry.doc_id,
                &entry.collection_id,
                &entry.creator,
                entry.sender_peer.as_deref(),
                entry.is_explicit_replicator,
            )
            .with_explicit_replay_authorization(entry.explicit_replay_authorization.clone());
            metadata.doc_id = metadata.doc_id.filter(|id| !id.is_empty());
            metadata.collection_id = metadata.collection_id.filter(|id| !id.is_empty());
            metadata.creator = metadata.creator.filter(|creator| !creator.is_empty());
            if ready.is_cancelled() {
                continue;
            }
            let outcome = self.merge_with_retries(&entry.cid, &data, metadata).await;
            tracing::debug!(cid = %entry.cid, ?outcome, "Re-drove deferred composite");
            let forward = match &outcome {
                Ok(MergeOutcome::Merged) => true,
                Ok(MergeOutcome::Skipped {
                    reason,
                    terminal: true,
                }) => {
                    MergeOutcome::skip_reason_is_applied(reason)
                        && !matches!(self.blockstore.is_merged(&entry.cid).await, Ok(true))
                }
                _ => false,
            };
            if forward {
                if let Some(sink) = self.redriven_merge_sink() {
                    sink.forward(RedrivenMerge::new(entry, data)).await;
                }
            }
        }
        if self.deferred.has_ready() {
            tracing::debug!("Re-drive budget spent; remaining composites drain on the next merge");
        }
    }
}
