use super::hook::CompositePostCommitAction;
use super::*;
use storage::corekv::OnCommit;

use defra_core::merge::MergeBlock;

/// Event collected during batch processing, emitted after commit.
pub(crate) struct PendingMergeEvent {
    pub message: Message,
}

/// Local-write broadcast submitted in strict commit-receipt order
/// (`OnCommit::Ordered`) so concurrent commits never reorder outbound updates.
pub(crate) struct OrderedBroadcast {
    pub(crate) broadcaster: Option<Arc<dyn crate::event::emission::TxnBroadcaster>>,
    pub(crate) local_commit_release: Option<Arc<dyn crate::merge::governance::LocalCommitRelease>>,
    pub(crate) doc_cid: Cid,
    pub(crate) doc_block: bytes::Bytes,
    pub(crate) event: Option<crate::event::emission::TxnBroadcastEvent>,
}

impl OrderedBroadcast {
    /// Registers release + broadcast submission in strict commit-receipt order
    /// (`OnCommit::Ordered`) and awaits durable marker handoff in
    /// `OnCommit::Async`, matching `event::emission::register_update_event_callback`.
    pub(crate) fn register_on_commit(self, txn: &crate::txn::DbTxn) -> crate::error::Result<()> {
        let delivered = self
            .broadcaster
            .is_some()
            .then(|| Arc::new(regolith::sync::Event::new()));
        let handed = delivered.clone();
        let Self {
            broadcaster,
            local_commit_release,
            doc_cid,
            doc_block,
            event,
        } = self;
        txn.on_commit(OnCommit::Ordered(Box::new(move || {
            if let Some(release) = &local_commit_release {
                release.committed(doc_cid, doc_block.clone());
            }
            if let (Some(broadcaster), Some(event), Some(handed)) = (&broadcaster, &event, &handed)
            {
                broadcaster.submit_update(
                    event.clone(),
                    crate::event::emission::BroadcastDone::from_event(Arc::clone(handed)),
                );
            }
        })))?;
        if let Some(delivered) = delivered {
            txn.on_commit(OnCommit::Async(Box::new(move || {
                Box::pin(async move { delivered.wait().await })
            })))?;
        }
        Ok(())
    }
}

/// Post-commit side effect collected during merge processing.
pub(crate) enum PendingPostCommitAction {
    /// Async side effect executed after commit.
    Async(Box<dyn CompositePostCommitAction>),
    /// Broadcast registered on the committing transaction via `OnCommit::Ordered`.
    OrderedBroadcast(Box<OrderedBroadcast>),
}

impl PendingPostCommitAction {
    pub(crate) fn async_action(action: Box<dyn CompositePostCommitAction>) -> Self {
        Self::Async(action)
    }

    pub(crate) fn ordered_broadcast(broadcast: OrderedBroadcast) -> Self {
        Self::OrderedBroadcast(Box::new(broadcast))
    }
}

/// Drains `pending_post_commit_actions`, registering any commit-ordered
/// broadcasts on `txn` before commit and returning remaining async actions.
pub(crate) fn drain_post_commit_actions(
    txn: &crate::txn::DbTxn,
    pending_post_commit_actions: &SegQueue<PendingPostCommitAction>,
) -> std::result::Result<Vec<Box<dyn CompositePostCommitAction>>, MergeError> {
    let mut actions = Vec::new();
    while let Some(item) = pending_post_commit_actions.pop() {
        match item {
            PendingPostCommitAction::Async(action) => actions.push(action),
            PendingPostCommitAction::OrderedBroadcast(broadcast) => {
                broadcast
                    .register_on_commit(txn)
                    .map_err(MergeError::Database)?;
            }
        }
    }
    Ok(actions)
}

/// Field blocks that should be marked merged in the blockstore once the
/// surrounding batch transaction commits. The blockstore's merged-set is the
/// single source of CRDT idempotency; see #847.
pub(crate) struct PendingFieldBlockFinalization {
    pub cids: Vec<Cid>,
}

#[cfg(test)]
#[path = "../../../tests/merge/batch_retry.rs"]
mod retry_tests;

struct BatchMergeRetryAttempt {
    handler: DbMergeHandler,
    blocks: Vec<MergeBlock>,
    retry_deks: Vec<RetryDecryptionKeys>,
    prefetch_requested: Vec<Arc<std::sync::atomic::AtomicBool>>,
    /// The blocks are a backup's, merged with restore metadata.
    restore: bool,
}

impl storage::corekv::RetryAttemptFn for BatchMergeRetryAttempt {
    fn run<'a>(
        &'a mut self,
        retry: &'a mut dyn storage::corekv::RetryTxn,
    ) -> storage::corekv::RetryAttemptFuture<'a> {
        Box::pin(async move {
            match self.run_attempt(retry).await {
                Ok(outcomes) => Ok(Box::new(outcomes) as storage::corekv::RetryAttemptValue),
                Err(error) => Err(storage::corekv::RetryAttemptError::Abort(Box::new(error))),
            }
        })
    }
}

impl BatchMergeRetryAttempt {
    async fn run_attempt(
        &mut self,
        retry: &mut dyn storage::corekv::RetryTxn,
    ) -> Result<Vec<Result<MergeOutcome, MergeError>>, MergeError> {
        for requested in &self.prefetch_requested {
            requested.store(false, std::sync::atomic::Ordering::Release);
        }
        // The previous attempt's transaction is gone, and Regolith re-enters
        // this attempt object after failing its callbacks: its wake keys
        // describe merges that never committed.
        self.handler.clear_wakes();
        let merged_composite_generation = self.handler.db.merged_composite_generation();
        let merged_collection_generation = self.handler.db.merged_collection_generation();

        let io = retry
            .begin_attempt_io()
            .map_err(|error| MergeError::Database(crate::error::Error::Storage(error)))?;
        let basic_txn =
            datastore::BasicTxn::from_retry_attempt_io(io, 0, self.handler.db.crdts().clone());
        let txn = self.handler.db.new_db_txn(basic_txn);
        // A backup import's merges are its writes: check in this transaction
        // that the caller may still import, as the import's own writes do, so
        // a `backup-import` revoked mid-import commits no document after it
        // (`defra.backup.car.import`). Checked before any block is read: a
        // caller that may not import is refused the whole batch, not left to
        // learn it from whichever block fails first.
        #[cfg(not(target_arch = "wasm32"))]
        if let Some(caller) = &self.handler.import_caller {
            crate::backup::allowed_in(caller, &self.handler.db, &txn)
                .await
                .map_err(MergeError::import_refused)?;
        }
        for block in &self.blocks {
            if let Some(collection) = self
                .handler
                .block_collection(&block.collection_id, None)
                .await?
            {
                txn.validate_collection_schema_for_write(&collection)
                    .await
                    .map_err(MergeError::Database)?;
            }
        }
        let batch_merged = cid_set();
        let batch_merged_collections = cid_set();
        let pending_events: SegQueue<PendingMergeEvent> = SegQueue::new();
        let pending_post_commit_actions: SegQueue<PendingPostCommitAction> = SegQueue::new();
        let pending_field_block_finalizations: SegQueue<PendingFieldBlockFinalization> =
            SegQueue::new();
        let mut outcomes = Vec::with_capacity(self.blocks.len());
        let mut batch_error = None;
        let mut grant_requests = Vec::new();

        {
            let datastore = txn.datastore()?;
            let headstore = txn.headstore()?;
            let systemstore = txn.systemstore()?;
            for (block_index, block) in self.blocks.iter().enumerate() {
                let block_handler = self.handler.with_retry_decryption_context(
                    Arc::clone(&self.retry_deks[block_index]),
                    Arc::clone(&self.prefetch_requested[block_index]),
                );
                let metadata = if self.restore {
                    BlockMetadata::restore(&block.doc_id, &block.collection_id, &block.creator)
                } else {
                    batch_block_metadata(block)
                };
                if !grant_requests.is_empty() {
                    match block_handler
                        .probe_batch_grant(
                            &systemstore,
                            &headstore,
                            block,
                            &metadata,
                            &batch_merged,
                        )
                        .await
                    {
                        Err(MergeError::NeedsGrantInput(request)) => grant_requests.push(*request),
                        Err(_) => break,
                        Ok(()) => {}
                    }
                    continue;
                }
                let result = block_handler
                    .process_block_in_txn(
                        &datastore,
                        &headstore,
                        &systemstore,
                        &block.cid,
                        &block.block_data,
                        &metadata,
                        &batch_merged,
                        &batch_merged_collections,
                        &pending_events,
                        &pending_post_commit_actions,
                        &pending_field_block_finalizations,
                    )
                    .await;
                match result {
                    Err(MergeError::NeedsGrantInput(request)) => {
                        grant_requests.push(*request);
                    }
                    Ok(MergeOutcome::Rejected { reason }) => {
                        batch_error = Some(MergeError::UniqueConstraintViolation(reason));
                        break;
                    }
                    Ok(outcome) => outcomes.push(Ok(outcome)),
                    Err(MergeError::NeedsDecryptionKey(encryption_cid)) => {
                        batch_error = Some(MergeError::NeedsBatchDecryptionKey {
                            block_index,
                            encryption_cid,
                        });
                        break;
                    }
                    Err(error) => {
                        batch_error = Some(error);
                        break;
                    }
                }
            }
        }

        if !grant_requests.is_empty() {
            batch_error = Some(MergeError::NeedsBatchGrantInput(grant_requests));
        }
        if let Some(error) = batch_error {
            let _ = txn.discard();
            return Err(error);
        }

        let handler = self.handler.clone();
        let merged_composites: Vec<_> = batch_merged.keys().collect();
        let merged_collections: Vec<_> = batch_merged_collections.keys().collect();
        let mut events = Vec::with_capacity(pending_events.len());
        while let Some(event) = pending_events.pop() {
            events.push(event.message);
        }
        let actions = drain_post_commit_actions(&txn, &pending_post_commit_actions)?;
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
                    tracing::warn!(error = %error, "Post-commit batch merge action failed");
                }
            }
            handler
                .best_effort_finalize_linked_field_blocks(&field_cids)
                .await;
        };

        if events.is_empty() {
            txn.on_commit(OnCommit::Async(Box::new(move || Box::pin(after_commit))))?;
        } else {
            txn.on_commit(OnCommit::OrderedAsync(Box::new(move || {
                Box::pin(async move {
                    after_commit.await;
                    Ok(())
                })
            })))?;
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
        Ok(outcomes)
    }
}

fn batch_block_metadata(block: &MergeBlock) -> BlockMetadata<'_> {
    BlockMetadata::normal(
        &block.doc_id,
        &block.collection_id,
        &block.creator,
        block.sender_peer.as_deref(),
        block.is_explicit_replicator,
    )
    .with_explicit_replay_authorization(block.explicit_replay_authorization.clone())
}

impl DbMergeHandler {
    /// Process blocks individually, each with its own transaction.
    pub(crate) async fn merge_blocks_individually(
        &self,
        blocks: &[MergeBlock],
    ) -> Vec<Result<MergeOutcome, MergeError>> {
        let mut results = Vec::with_capacity(blocks.len());
        for block in blocks {
            if let Err(error) = self
                .validate_explicit_replay_authorization(
                    block.explicit_replay_authorization.as_ref(),
                    block,
                )
                .await
            {
                results.push(Err(error));
                continue;
            }

            let metadata = BlockMetadata::normal(
                &block.doc_id,
                &block.collection_id,
                &block.creator,
                block.sender_peer.as_deref(),
                block.is_explicit_replicator,
            )
            .with_explicit_replay_authorization(block.explicit_replay_authorization.clone());

            // Conflict retry lives inside `handle_block` (Go's MaxTxnRetries
            // parity), so every caller — including the parallel replication
            // workers — gets it, not just this batch fallback.
            // The caller hands what stays unmerged over from an import once
            // for the batch (`release_from_import`), so not here.
            results.push(
                self.merge_and_redrive(&block.cid, &block.block_data, metadata)
                    .await,
            );
        }
        results
    }

    /// Attempt batch merge with binary-split retry on failure.
    ///
    /// Tries the whole batch first. On failure, splits into two halves and
    /// recurses on each half. A single root also uses the shared transaction:
    /// its history may contain thousands of revisions. Only a failed singleton
    /// falls back to individual processing. This isolates bad blocks with ~log2(N) batch attempts
    /// instead of falling back to N individual transactions.
    #[allow(clippy::type_complexity)]
    pub(crate) fn try_batch_merge_with_split<'a>(
        &'a self,
        blocks: &'a [MergeBlock],
    ) -> defra_core::thread_bounds::MaybeBoxFuture<'a, Vec<Result<MergeOutcome, MergeError>>> {
        Box::pin(async move {
            if blocks.is_empty() {
                return Vec::new();
            }

            match self.try_batch_merge_merge(blocks).await {
                Ok(results) => results,
                Err(e) => {
                    if blocks.len() == 1 {
                        return self.merge_blocks_individually(blocks).await;
                    }
                    tracing::debug!(
                        error = %e,
                        batch_size = blocks.len(),
                        "Batch merge failed, splitting in half"
                    );
                    let mid = blocks.len() / 2;
                    let (left, right) = blocks.split_at(mid);
                    let mut results = self.try_batch_merge_with_split(left).await;
                    results.extend(self.try_batch_merge_with_split(right).await);
                    results
                }
            }
        })
    }

    /// Attempt to merge all blocks within a single shared transaction.
    ///
    /// If any block fails, the entire transaction is rolled back and the caller
    /// should fall back to per-block processing.
    pub async fn try_batch_merge(
        &self,
        blocks: &[MergeBlock],
    ) -> crate::Result<Vec<crate::Result<MergeOutcome>>> {
        self.try_batch_merge_merge(blocks)
            .await
            .map(|results| {
                results
                    .into_iter()
                    .map(|result| result.map_err(crate::Error::from))
                    .collect()
            })
            .map_err(crate::Error::from)
    }

    pub(crate) async fn try_batch_merge_merge(
        &self,
        blocks: &[MergeBlock],
    ) -> Result<Vec<Result<MergeOutcome, MergeError>>, MergeError> {
        self.merge_in_one_txn(blocks, false).await
    }

    /// Merges a backup's heads, each with the checks a restore's lone merge
    /// makes, in one shared transaction, in order. Any block that cannot
    /// merge there fails the whole transaction, and the caller merges the
    /// blocks one by one instead.
    #[cfg(all(not(target_arch = "wasm32"), any(test, feature = "car-backup")))]
    pub(crate) async fn try_restore_batch(
        &self,
        blocks: &[MergeBlock],
    ) -> Result<Vec<Result<MergeOutcome, MergeError>>, MergeError> {
        self.merge_in_one_txn(blocks, true).await
    }

    async fn merge_in_one_txn(
        &self,
        blocks: &[MergeBlock],
        restore: bool,
    ) -> Result<Vec<Result<MergeOutcome, MergeError>>, MergeError> {
        if blocks.is_empty() {
            return Ok(Vec::new());
        }

        // Authorization is immutable request input, so validate it before the
        // engine starts replaying transaction attempts.
        for block in blocks {
            self.validate_explicit_replay_authorization(
                block.explicit_replay_authorization.as_ref(),
                block,
            )
            .await?;
        }

        // Never share a CID-only memo across block authorization contexts.
        // Each block owns a small key map, even when two blocks reference the
        // same encryption block under different explicit replay principals.
        let retry_deks: Vec<RetryDecryptionKeys> =
            blocks.iter().map(|_| retry_decryption_keys()).collect();
        let prefetch_requested: Vec<_> = blocks
            .iter()
            .map(|_| Arc::new(AtomicBool::new(false)))
            .collect();
        let kms_contexts: Vec<_> = blocks
            .iter()
            .map(|block| Self::kms_request_context(Some(&batch_block_metadata(block))))
            .collect();
        self.prefill_batch_keys(blocks, &kms_contexts, &retry_deks)
            .await;
        #[cfg_attr(target_arch = "wasm32", allow(clippy::arc_with_non_send_sync))]
        let retry_inputs = Arc::new(query::prepared::PreparedInputMemo::default());
        let grant_inputs = super::grant_input::inputs();

        let result = loop {
            let attempt = BatchMergeRetryAttempt {
                handler: self
                    .with_retry_inputs(Arc::clone(&retry_inputs))
                    .with_grant_inputs(Arc::clone(&grant_inputs))
                    .with_fresh_wakes(),
                blocks: blocks.to_vec(),
                retry_deks: retry_deks.clone(),
                prefetch_requested: prefetch_requested.clone(),
                restore,
            };
            match self
                .db
                .store()
                .transact_retry(self.db.options().retry_options(), Box::new(attempt))
                .await
            {
                Ok(value) => {
                    break value
                        .downcast::<Vec<Result<MergeOutcome, MergeError>>>()
                        .map(|outcomes| *outcomes)
                        .map_err(|_| {
                            MergeError::MergeFailed("invalid batch merge retry result".into())
                        });
                }
                Err(error) => match error.downcast_abort::<MergeError>() {
                    Ok(MergeError::NeedsBatchDecryptionKey {
                        block_index,
                        encryption_cid,
                    }) => {
                        let Some(kms) = self.kms() else {
                            break Err(MergeError::Kms(kms::Error::KeyUnavailable));
                        };
                        let (Some(context), Some(block_keys)) =
                            (kms_contexts.get(block_index), retry_deks.get(block_index))
                        else {
                            break Err(MergeError::MergeFailed(
                                "batch merge requested a DEK for an invalid block index".into(),
                            ));
                        };
                        if block_keys.contains_key(&encryption_cid) {
                            break Err(repeated_key_request(&encryption_cid));
                        }
                        match kms
                            .get_keys(context, std::slice::from_ref(&encryption_cid))
                            .await
                        {
                            Ok(results) => match results.wait_all().await {
                                Ok(mut keys) => match keys.remove(&encryption_cid) {
                                    Some(key) => {
                                        block_keys.insert(encryption_cid, Zeroizing::new(key));
                                    }
                                    None => break Err(MergeError::Kms(kms::Error::KeyUnavailable)),
                                },
                                Err(error) => break Err(MergeError::Kms(error)),
                            },
                            Err(error) => break Err(MergeError::Kms(error)),
                        }
                    }
                    Ok(MergeError::NeedsBatchGrantInput(requests)) => {
                        if let Err(error) = self.answer_grant_inputs(&grant_inputs, requests).await
                        {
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

        // Start ownership-gate prefetches only after the engine has stopped
        // invoking attempts. Each uses the corresponding block's auth context.
        for (index, block) in blocks.iter().enumerate() {
            if prefetch_requested[index].load(std::sync::atomic::Ordering::Acquire) {
                if let Ok(decoded) = Block::from_dag_cbor(&block.block_data) {
                    if let Some(encryption_cid) = decoded.encryption {
                        self.spawn_dek_prefetch(encryption_cid, &batch_block_metadata(block));
                    }
                }
            }
        }

        result
    }

    /// Fills each block's key map before the first attempt: one KMS request
    /// per authorization context for every key its blocks decrypt with, and
    /// each block given only the keys asked under its own context.
    async fn prefill_batch_keys(
        &self,
        blocks: &[MergeBlock],
        contexts: &[kms::RequestContext],
        retry_deks: &[RetryDecryptionKeys],
    ) {
        if self.kms().is_none() {
            return;
        }
        let mut needed = Vec::with_capacity(blocks.len());
        for block in blocks {
            needed.push(match Block::from_dag_cbor(&block.block_data) {
                Ok(decoded) => self.merge_key_cids(&decoded).await,
                Err(_) => Vec::new(),
            });
        }
        let mut grouped: Vec<(&kms::RequestContext, Vec<usize>)> = Vec::new();
        for (index, context) in contexts.iter().enumerate() {
            match grouped.iter_mut().find(|(seen, _)| *seen == context) {
                Some((_, members)) => members.push(index),
                None => grouped.push((context, vec![index])),
            }
        }
        for (context, members) in grouped {
            let mut cids: Vec<Cid> = members
                .iter()
                .flat_map(|index| needed[*index].iter().copied())
                .collect();
            cids.sort_unstable();
            cids.dedup();
            let answers = self.fetch_merge_keys(context, &cids).await;
            for index in members {
                for (cid, answer) in &answers {
                    if let (Ok(key), true) = (answer, needed[index].contains(cid)) {
                        retry_deks[index].insert(*cid, key.clone());
                    }
                }
            }
        }
    }

    async fn verified_batch_block<'a>(
        &self,
        cid: &Cid,
        block_data: &[u8],
        metadata: &BlockMetadata<'a>,
    ) -> Result<(Block, BlockMetadata<'a>), MergeError> {
        // Decode the block from DAG-CBOR
        let block =
            Block::from_dag_cbor(block_data).map_err(|e| MergeError::BlockDecode(e.to_string()))?;

        // Verify block signature (batch path). Clone metadata so we can
        // set verified_creator from the cryptographic verification result.
        let mut metadata = metadata.clone();
        if !metadata.is_recovery {
            let verified = self
                .verify_block_signature_merge(cid, &block, block_data)
                .await?;
            metadata.verified_creator = verified;
        }

        Ok((block, metadata))
    }

    /// Once a fallback is missing the transaction will be discarded. Only
    /// prepare later roots to collect their missing inputs, never apply them.
    async fn probe_batch_grant(
        &self,
        systemstore: &NamespaceView,
        headstore: &NamespaceView,
        item: &MergeBlock,
        metadata: &BlockMetadata<'_>,
        merged: &CidSet,
    ) -> Result<(), MergeError> {
        let cid = &item.cid;
        let (block, mut metadata) = self
            .verified_batch_block(cid, &item.block_data, metadata)
            .await?;
        let CrdtDelta::Composite(payload) = &block.delta else {
            return Ok(());
        };
        if block.encryption.is_some() || self.has_merged_composite(cid) || merged.contains_key(cid)
        {
            return Ok(());
        }
        let doc = self
            .resolve_composite_doc_id_in_txn(systemstore, cid, &block, 0)
            .await?;
        if !Self::composite_was_applied(systemstore, headstore, cid, payload, &doc).await? {
            let collection = self
                .block_collection(&payload.collection_version_id, metadata.collection_id)
                .await?;
            if self
                .check_replicator_grant(
                    systemstore,
                    super::replicator_grant::ReplicatorDecision::new(
                        collection.as_ref(),
                        &mut metadata,
                        &doc,
                        block.states_no_owner(),
                        &crate::merge::replica::ReplicaStep::Gate,
                    ),
                )
                .await?
                .is_some()
            {
                return Ok(());
            }
            self.prepare_composite_merge(
                cid,
                &block,
                payload,
                &metadata,
                &doc,
                super::composite::CompositeMergeMode::Batch,
            )
            .await?;
        }
        Ok(())
    }

    /// Decode and apply a block within the caller-owned attempt.
    #[allow(clippy::too_many_arguments)]
    pub(crate) async fn process_block_in_txn(
        &self,
        datastore: &NamespaceView,
        headstore: &NamespaceView,
        systemstore: &NamespaceView,
        cid: &Cid,
        block_data: &[u8],
        metadata: &BlockMetadata<'_>,
        batch_merged: &CidSet,
        batch_merged_collections: &CidSet,
        pending_events: &SegQueue<PendingMergeEvent>,
        pending_post_commit_actions: &SegQueue<PendingPostCommitAction>,
        pending_field_block_finalizations: &SegQueue<PendingFieldBlockFinalization>,
    ) -> Result<MergeOutcome, MergeError> {
        let (block, metadata) = self.verified_batch_block(cid, block_data, metadata).await?;

        // A causal or tagged field's heads move only with its composite, so
        // its block merges there, against those heads.
        if self
            .db
            .crdts()
            .delta(&block.delta, CType::None)
            .is_ok_and(|crdt| crdt.causal().is_some() || crdt.tagged().is_some())
        {
            return Ok(MergeOutcome::terminal_skip(
                "causal or tagged field block merged via its composite",
            ));
        }

        // Same ownership-before-decryption gate as the non-batch dispatch in
        // `mod.rs::handle_block`: a standalone encrypted field block can only
        // merge once the ownership index names it a single owner, so check
        // that before paying for a (possibly cross-network) KMS fetch whose
        // result would just be discarded by the dispatch below.
        if block.encryption.is_some()
            && block.delta.field().is_some()
            && self
                .resolve_field_block_identity(systemstore, cid)
                .await?
                .is_none()
        {
            // Still REQUEST the DEK (detached) — see the twin gate in
            // `mod.rs::handle_block` for the Go-parity rationale.
            if let Some(enc_cid) = block.encryption {
                if !self.request_retry_dek_prefetch() {
                    self.spawn_dek_prefetch(enc_cid, &metadata);
                }
            }
            return Ok(MergeOutcome::terminal_skip(
                super::FIELD_BLOCK_MERGED_VIA_COMPOSITE,
            ));
        }

        // Decrypt delta data if the block has encryption
        let mut decrypted_block;
        let effective_block = match block.delta.field() {
            Some(delta) if block.encryption.is_some() => {
                match self
                    .decrypt_block_data_merge(
                        delta.data,
                        block.encryption.as_ref(),
                        Some(&metadata),
                    )
                    .await
                {
                    Ok(decrypted_data) => {
                        decrypted_block = block.clone();
                        if let Some(data) = decrypted_block.delta.field_data_mut() {
                            *data = decrypted_data;
                        }
                        &decrypted_block
                    }
                    Err(MergeError::Kms(kms::Error::AccessDenied { .. })) => {
                        return Ok(MergeOutcome::terminal_skip(
                            "encryption key unavailable for standalone field block",
                        ));
                    }
                    Err(error @ (MergeError::NeedsDecryptionKey(_) | MergeError::Kms(_))) => {
                        return Err(error)
                    }
                    Err(_) => &block,
                }
            }
            _ => &block,
        };

        // Dispatch based on delta type
        match &effective_block.delta {
            CrdtDelta::Composite(payload) => {
                self.process_composite_delta_in_txn(
                    datastore,
                    headstore,
                    systemstore,
                    cid,
                    &block,
                    payload,
                    &metadata,
                    false,
                    batch_merged,
                    batch_merged_collections,
                    pending_events,
                    pending_post_commit_actions,
                    pending_field_block_finalizations,
                    0,
                )
                .await
            }
            CrdtDelta::Collection(payload) => {
                self.process_collection_delta_in_txn(
                    datastore,
                    headstore,
                    systemstore,
                    cid,
                    &block,
                    payload,
                    &metadata,
                    batch_merged,
                    batch_merged_collections,
                    pending_events,
                    pending_post_commit_actions,
                    pending_field_block_finalizations,
                    0,
                )
                .await
            }
            delta if delta.field().is_some() => {
                let Some((doc_id_str, doc_short_id)) =
                    self.resolve_field_block_identity(systemstore, cid).await?
                else {
                    return Ok(MergeOutcome::terminal_skip(
                        super::FIELD_BLOCK_MERGED_VIA_COMPOSITE,
                    ));
                };
                let mut ds = datastore.clone();
                let result = self
                    .merge_field_in_txn_merge(
                        &mut ds,
                        headstore,
                        cid,
                        delta,
                        metadata.collection_id,
                        &doc_id_str,
                        doc_short_id,
                    )
                    .await?;
                if result.applied && block.is_encrypted() {
                    // The value changed before the composite that links this
                    // block marks the document.
                    let mut write = storage::merge::head_set::Write::default();
                    crate::block::heads::document::mark_encrypted(&mut write);
                    crate::block::heads::document::commit(headstore, doc_short_id, &write, None)
                        .await
                        .map_err(MergeError::from_storage_boundary)?;
                }
                if result.replicated_op() {
                    pending_field_block_finalizations
                        .push(PendingFieldBlockFinalization { cids: vec![*cid] });
                }
                Ok(if result.deferred {
                    MergeOutcome::terminal_skip(
                        "merged via its composite: no document value on its schema version",
                    )
                } else if result.applied {
                    MergeOutcome::Merged
                } else {
                    MergeOutcome::terminal_skip("rejected by CRDT")
                })
            }
            CrdtDelta::FieldDefinition(_) => Ok(MergeOutcome::terminal_skip(
                "field definition processed with collection",
            )),
            CrdtDelta::CollectionDefinition(payload) => {
                // CollectionDefinition uses its own txn (rare, not worth batching)
                self.process_collection_definition_delta_merge(cid, &block, payload, &metadata)
                    .await
            }
            CrdtDelta::Immutable(_) => Ok(MergeOutcome::terminal_skip(
                "immutable block merged via its composite",
            )),
            CrdtDelta::CollectionSet(_) => Ok(MergeOutcome::terminal_skip("collection set delta")),
            // Only the variant discriminant is reported — `CrdtDelta` carries
            // field-value bytes from user documents and must not be formatted
            // into error strings that may end up in logs.
            other => Err(MergeError::UnsupportedDelta(format!(
                "unhandled CrdtDelta variant in batch dispatch: {:?}",
                std::mem::discriminant(other)
            ))),
        }
    }
}

#[cfg(all(test, not(target_arch = "wasm32")))]
mod import_permission_tests {
    use std::sync::Arc;

    use acp::PersistentZanzibarStore;
    use defra_core::merge::{BlockMetadata, MergeBlock, MergeHandler};
    use identity::Did;
    use storage::RegolithStore;

    use super::DbMergeHandler;
    use crate::nac::{NacConfig, NacManager};
    use crate::{DbOptions, DB};

    const OWNER: &str = "did:key:z6MkhaXgBZDvotDkL5257faiztiGiC2QtKLGpbnnEGta2doK";
    const WRITER: &str = "did:key:z6MkpTHR8VNsBxYAAWHut2Geadd9jSwuBV8xRoAnwWsdvktH";

    /// A batch's merge is a write: with the `backup-import` grant taken after
    /// the import began, the merge transaction refuses it, so nothing it held
    /// commits (`defra.backup.car.import`).
    #[test]
    fn a_restore_batch_whose_import_grant_is_revoked_merges_nothing() {
        workers::block_on(async {
            let store = Arc::new(RegolithStore::in_memory().unwrap());
            // Bound to the node's store, as a node's node access control is:
            // the decision is then read in the merge's own transaction.
            let nac = Arc::new(NacManager::new_bound(
                Arc::new(PersistentZanzibarStore::from_store(Arc::clone(&store))),
                NacConfig::new().with_enabled(),
            ));
            let (owner, writer) = (Did::new(OWNER).unwrap(), Did::new(WRITER).unwrap());
            nac.initialize(Some(&owner)).await.unwrap();
            nac.add_permission_grant(&owner, &writer, acp::nac::NodePermission::BackupImport)
                .await
                .unwrap();
            let database = Arc::new(
                DB::open_from_arc_with_options(Arc::clone(&store), DbOptions::new())
                    .await
                    .unwrap(),
            );
            database.set_nac_manager(nac.clone());
            let blockstore = Arc::new(
                blockstore::DefraBlockstore::new(Arc::clone(database.store()), true)
                    .with_max_txn_retries(database.options().max_txn_retries())
                    .placed_on(database.pool()),
            );
            let caller = Arc::new(
                defra_core::RequestContext::default().with_identity(Some(writer.to_string())),
            );
            let handler = DbMergeHandler::new_with_max_merge_depth(
                Arc::clone(&database),
                Arc::clone(&blockstore),
                database.options().max_merge_depth(),
            )
            .with_import_caller(Arc::clone(&caller));

            // The grant goes after the handler was built, as it does while an
            // import runs.
            nac.remove_permission_grant(&owner, &writer, acp::nac::NodePermission::BackupImport)
                .await
                .unwrap();

            // Any block at all: the transaction is refused before it looks at
            // this one, so the merge must not answer an outcome for it.
            let merged = handler
                .try_restore_batch(&[MergeBlock {
                    cid: cid_placeholder(),
                    block_data: bytes::Bytes::from_static(b"not a block"),
                    doc_id: "bae-doc".to_string(),
                    collection_id: "bae-collection".to_string(),
                    creator: String::new(),
                    sender_peer: None,
                    is_explicit_replicator: false,
                    explicit_replay_authorization: None,
                    verified_creator: None,
                }])
                .await;
            let refused = merged.expect_err("a merge after the grant was revoked");
            assert!(
                refused.to_string().contains("backup-import"),
                "the merge was not refused for the permission: {refused}"
            );

            // The single-head path, which a batch's heads fall back to when
            // its shared transaction fails: it checks in its own transaction
            // too, so a fallback cannot merge what the batch refused.
            let merged = handler
                .handle_block(
                    &cid_placeholder(),
                    b"not a block",
                    BlockMetadata::restore("bae-doc", "bae-collection", ""),
                )
                .await;
            let refused = merged.expect_err("a lone merge after the grant was revoked");
            assert!(
                refused.to_string().contains("backup-import"),
                "the lone merge was not refused for the permission: {refused}"
            );
        })
        .unwrap();
    }

    fn cid_placeholder() -> cid::Cid {
        defra_core::block::generate_cid_from_bytes(b"collection").unwrap()
    }
}
