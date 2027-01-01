use super::batch::{
    drain_post_commit_actions, PendingFieldBlockFinalization, PendingMergeEvent,
    PendingPostCommitAction,
};
use super::frame_source::FrameSource;
use super::protected_update::Refusal;
use super::replicator_grant::ReplicatorDecision;
use super::*;
use crate::merge::governance::{Deferral, GovernedFrame, Judgement, WaitKey};
use crate::merge::replica::ReplicaStep;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum CompositeMergeMode {
    Standalone,
    Batch,
    History,
}

impl CompositeMergeMode {
    pub(crate) fn is_standalone(self) -> bool {
        matches!(self, Self::Standalone)
    }
}

pub struct CompositeMergeContext<'a, 'b> {
    pub(crate) cid: &'a Cid,
    pub(crate) block: &'a Block,
    pub(crate) payload: &'a defra_core::block::CompositeDeltaPayload,
    pub(crate) metadata: &'a BlockMetadata<'b>,
    pub(crate) doc_id_str: &'a str,
    pub(crate) doc_short_id: u64,
    pub(crate) collection: Option<Collection>,
    pub(crate) mode: CompositeMergeMode,
    /// What the merge does about the document as a replica, decided before
    /// the transaction opened.
    pub(crate) replica: ReplicaStep,
}

#[allow(clippy::too_many_arguments)]
impl<'a, 'b> CompositeMergeContext<'a, 'b> {
    fn new(
        cid: &'a Cid,
        block: &'a Block,
        payload: &'a defra_core::block::CompositeDeltaPayload,
        metadata: &'a BlockMetadata<'b>,
        doc_id_str: &'a str,
        doc_short_id: u64,
        collection: Option<Collection>,
        mode: CompositeMergeMode,
        replica: ReplicaStep,
    ) -> Self {
        Self {
            cid,
            block,
            payload,
            metadata,
            doc_id_str,
            doc_short_id,
            collection,
            mode,
            replica,
        }
    }

    /// The stable collection a merged update is observed under. Both merge
    /// paths refuse a block whose collection did not resolve before building
    /// the context, so a missing one here is a broken invariant, reported as
    /// such rather than replaced by the version ID.
    fn observation_collection_id(&self) -> std::result::Result<String, MergeError> {
        self.collection
            .as_ref()
            .map(|collection| collection.collection_id().to_owned())
            .ok_or_else(|| {
                MergeError::MissingMetadata(format!(
                    "Collection not found for collection_version_id: {}",
                    self.payload.collection_version_id
                ))
            })
    }
}

#[derive(Default)]
pub struct CompositeMergeState {
    pub(crate) genesis_reader: Option<identity::Did>,
    pub(crate) field_block_priorities: RapidHashMap<Cid, u64>,
    pub(crate) field_priorities: RapidHashMap<String, crate::collection::value::FieldOrder>,
    pub(crate) field_values: RapidHashMap<String, NormalValue>,
    /// The operations the document value's whole put lands, by field
    /// ([`FieldMergeResult::op`](super::field::FieldMergeResult)).
    pub(crate) field_ops: RapidHashMap<String, document::FieldOp>,
    pub(crate) any_field_applied: bool,
    /// A field block was applied or repeated the stored state, rather than
    /// lose to a different one: the block is an update of this document.
    pub(crate) any_field_stands: bool,
    /// A field block of a type this node lacks was parked: the document is
    /// still made, so the block's replay has one to merge into.
    pub(crate) parked_fields: bool,
    pub(crate) encrypted_policy_checked: bool,
    pub(crate) field_block_heads: RapidHashMap<String, Vec<Cid>>,
    pub(crate) owned_field_cids: Vec<Cid>,
    pub(crate) linked_field_cids: Vec<Cid>,
    pub(crate) linked_encryption_cids: Vec<Cid>,
    /// The signature blocks of the linked field blocks: the document owns
    /// them too, and the merge marks them merged.
    pub(crate) linked_signature_cids: Vec<Cid>,
    /// Fields of each linked Immutable block: their heads are the block.
    pub(crate) immutable_block_fields: RapidHashMap<Cid, Vec<String>>,
    pub(crate) is_branchable: bool,
    /// The document's head set and stored value, read once for the block.
    pub(crate) reads: super::block_reads::BlockReads,
    /// Unique-index collisions this merge resolved, published after commit.
    pub(crate) unique_conflicts: Vec<events::UniqueIndexConflictData>,
    /// The chunks this merge built for the merged text, published after commit.
    pub(crate) rebuilt_chunks: Vec<events::Update>,
    /// A merged chunked parent and whether it is encrypted, for its chunks after the heads.
    pub(crate) chunked_parent: Option<(Document, bool)>,
    /// The document before this composite's field merges, read only when the
    /// collection has an index.
    pub(crate) indexed_before: Option<Option<Document>>,
    /// A counter operation on another version was translated onto the active
    /// representation. Its value must be stored there, not migrated again.
    pub(crate) active_result: bool,
}

impl CompositeMergeState {
    pub(super) fn is_encrypted(&self, block: &Block) -> bool {
        block.encryption.is_some() || !self.linked_encryption_cids.is_empty()
    }
}

pub(super) enum CompositeMergePreparation {
    Ready(Option<Box<Collection>>, ReplicaStep),
    Complete(MergeOutcome),
    Deferred {
        outcome: MergeOutcome,
        awaiting: Deferral,
    },
}

enum CompositeMergeFrame {
    Enter {
        cid: Cid,
        source: FrameSource<defra_core::block::CompositeDeltaPayload>,
        depth: usize,
    },
    Exit {
        cid: Cid,
        block: Block,
        payload: defra_core::block::CompositeDeltaPayload,
        doc_id: String,
        collection: Option<Box<Collection>>,
        is_root: bool,
        replica: ReplicaStep,
    },
}

impl DbMergeHandler {
    /// Process a Composite delta from a block.
    ///
    /// Composite deltas contain links to the actual field blocks.
    /// This method processes all linked blocks within a SINGLE transaction to ensure
    /// atomicity between CRDT field merges and document storage.
    ///
    /// When `from_collection` is true, this composite is being processed as part of
    /// a collection-level sync (BranchableSync). The caller (`process_collection_delta`)
    /// handles collection headstore updates, so we skip creating local collection blocks
    /// to avoid race conditions with _commits queries.
    pub async fn process_composite_delta(
        &self,
        cid: &Cid,
        block: &Block,
        payload: &defra_core::block::CompositeDeltaPayload,
        metadata: &BlockMetadata<'_>,
        from_collection: bool,
        depth: usize,
    ) -> crate::Result<MergeOutcome> {
        self.process_composite_delta_merge(cid, block, payload, metadata, from_collection, depth)
            .await
            .map_err(crate::Error::from)
    }

    pub(crate) async fn process_composite_delta_merge(
        &self,
        cid: &Cid,
        block: &Block,
        payload: &defra_core::block::CompositeDeltaPayload,
        metadata: &BlockMetadata<'_>,
        from_collection: bool,
        depth: usize,
    ) -> std::result::Result<MergeOutcome, MergeError> {
        if self.retry_inputs().is_some() {
            return self
                .process_composite_fast(cid, block, payload, metadata, from_collection, depth)
                .await;
        }
        #[cfg_attr(target_arch = "wasm32", allow(clippy::arc_with_non_send_sync))]
        let retry_inputs = Arc::new(query::prepared::PreparedInputMemo::default());
        let grant_inputs = super::grant_input::inputs();
        let context = defra_core::RequestContext::default();
        loop {
            let handler = self
                .with_retry_inputs(Arc::clone(&retry_inputs))
                .with_grant_inputs(Arc::clone(&grant_inputs));
            match handler
                .process_composite_fast(cid, block, payload, metadata, from_collection, depth)
                .await
            {
                Err(MergeError::NeedsGrantInput(request)) => {
                    self.answer_grant_input(&grant_inputs, *request).await?;
                }
                Err(MergeError::NeedsInput(request)) => {
                    retry_inputs
                        .answer_wave(&request, |wave| {
                            crate::write::prepare::resolve_inputs(&self.db, &context, wave)
                        })
                        .await
                        .map_err(|error| MergeError::MergeFailed(error.to_string()))?;
                }
                other => return other,
            }
        }
    }

    async fn process_composite_fast(
        &self,
        cid: &Cid,
        block: &Block,
        payload: &defra_core::block::CompositeDeltaPayload,
        metadata: &BlockMetadata<'_>,
        from_collection: bool,
        depth: usize,
    ) -> std::result::Result<MergeOutcome, MergeError> {
        // Fast path: gossip dual-broadcast (doc topic + collection topic) and
        // batch-merge retries re-deliver the same composite repeatedly, so a
        // hit here is the common case. Skip identity resolution and the
        // per-document guard for an already-merged block; the guarded re-check
        // below still covers the concurrent-first-delivery race.
        if self.has_merged_composite(cid) {
            return Ok(MergeOutcome::terminal_skip(MergeOutcome::ALREADY_MERGED));
        }

        // A reserved priority is decidable from the block alone, so reject it
        // before identity resolution can defer it as merely unresolved.
        if payload.priority == u64::MAX {
            return Err(MergeError::UnadvanceablePriority);
        }

        let doc_id_str = match self.resolve_composite_doc_id_merge(cid, block, depth).await {
            Ok(doc_id) => doc_id,
            Err(error) => {
                return self
                    .defer_unresolved_document(cid, block, payload, metadata, error)
                    .await;
            }
        };

        self.process_composite_delta_locked(
            cid,
            block,
            payload,
            metadata,
            from_collection,
            depth,
            doc_id_str,
        )
        .await
    }

    pub(crate) fn has_merged_composite(&self, cid: &Cid) -> bool {
        self.merged_composites
            .get(cid)
            .is_some_and(|merged| merged == self.db.merged_composite_generation())
    }

    fn has_batch_merged_composite(batch_merged: &CidSet, cid: &Cid) -> bool {
        batch_merged.contains_key(cid)
    }

    pub(super) async fn prepare_composite_merge(
        &self,
        cid: &Cid,
        block: &Block,
        payload: &defra_core::block::CompositeDeltaPayload,
        metadata: &BlockMetadata<'_>,
        doc_id: &str,
        mode: CompositeMergeMode,
    ) -> std::result::Result<CompositeMergePreparation, MergeError> {
        // Every composite write prepares here first, under the document it is
        // written to, in each mode: standalone, in a transaction, and the
        // history walk, root and ancestors alike.
        restore_owns(metadata, doc_id)?;
        if payload.priority == u64::MAX {
            return Err(MergeError::UnadvanceablePriority);
        }
        if mode.is_standalone() {
            tracing::info!(
                %cid,
                %doc_id,
                priority = payload.priority,
                status = payload.status,
                links = ?block.links,
                heads = ?block.heads,
                "Processing Composite delta (document-level)"
            );
        } else {
            tracing::info!(
                %cid,
                %doc_id,
                priority = payload.priority,
                "Processing Composite delta in batch txn"
            );
        }

        let collection = self
            .block_collection(&payload.collection_version_id, metadata.collection_id)
            .await?;

        let mut replica_step = ReplicaStep::Gate;
        if let Some(collection) = collection.as_ref() {
            // A governed collection is resolved from the block alone: were the
            // carrier's collection id honoured, a sender would pick the validator.
            if metadata.collection_id.is_some()
                && self.is_governed(collection.schema())
                && self
                    .block_collection(&payload.collection_version_id, None)
                    .await?
                    .is_none_or(|own| own.collection_id() != collection.collection_id())
            {
                return Ok(CompositeMergePreparation::Complete(
                    MergeOutcome::retryable_skip(format!(
                        "schema version {} is not held; a governed collection is resolved only from the block",
                        payload.collection_version_id
                    )),
                ));
            }

            if let Err(error) = collection.schema().require_history("a merge") {
                tracing::warn!(%cid, %doc_id, %error, "Refusing a peer's commit");
                return Ok(CompositeMergePreparation::Complete(MergeOutcome::rejected(
                    error.to_string(),
                )));
            }

            if self.composite_merge_hook().is_some_and(|hook| {
                crate::merge::unsigned::refuses_unsigned(
                    hook.refuses_unsigned(collection.schema()),
                    collection.schema(),
                    block,
                )
            }) {
                tracing::warn!(
                    %cid,
                    %doc_id,
                    collection = %collection.name(),
                    "Refusing an unsigned document of a collection under a policy"
                );
                return Ok(CompositeMergePreparation::Complete(MergeOutcome::rejected(
                    MergeOutcome::UNSIGNED_UNDER_POLICY,
                )));
            }

            // A restore is not a replicated write: a downsample source's
            // documents come back with it (`defra.backup.car.import.faithful`).
            let downsample_skip = match metadata.is_restore {
                true => None,
                false => self
                    .db
                    .replicated_downsample_source_skip_reason(collection.schema())?,
            };
            if let Some(reason) = downsample_skip {
                tracing::warn!(
                    collection = %collection.name(),
                    %doc_id,
                    %reason,
                    "Skipping replicated write into local-only downsample source"
                );
                return Ok(CompositeMergePreparation::Complete(
                    MergeOutcome::terminal_skip(reason),
                ));
            }

            match self
                .judge_governed(GovernedFrame {
                    cid,
                    block,
                    payload,
                    doc_id,
                    collection: collection.schema(),
                })
                .await?
            {
                Judgement::Ungoverned => {
                    // The genesis that states its document has no owner.
                    // Its signature, which covers the statement, is verified
                    // before the statement is recorded
                    // (`persist_merged_document`): a block it was added to
                    // or removed from is admitted here and fails there.
                    let no_owner = collection.schema().policy.is_some() && block.states_no_owner();
                    replica_step = self
                        .plan_replica_frame(cid, block, doc_id, collection.schema(), no_owner)
                        .await?;
                    let gated =
                        matches!(replica_step, ReplicaStep::Gate | ReplicaStep::Adopt { .. });
                    if let Some(hook) = self.composite_merge_hook().filter(|hook| {
                        gated && (!hook.supports_transactions() || !hook.uses_replicator_bypass())
                    }) {
                        let outcome = if hook.uses_replicator_bypass() {
                            if collection.schema().policy.is_none()
                                || metadata.allows_explicit_replay_for(collection.collection_id())
                            {
                                None
                            } else {
                                self.prepare_grant_fallback(
                                    collection.schema(),
                                    doc_id,
                                    metadata,
                                    no_owner,
                                )
                                .await?
                            }
                        } else {
                            hook.on_protected_composite(
                                doc_id,
                                collection.schema(),
                                metadata,
                                no_owner,
                            )
                            .await?
                        };
                        if let Some(outcome) = outcome {
                            return Ok(CompositeMergePreparation::Complete(outcome));
                        }
                    }

                    if gated {
                        match self
                            .check_protected_update(
                                cid,
                                block,
                                payload,
                                doc_id,
                                collection.schema(),
                                None,
                            )
                            .await?
                        {
                            None => {}
                            Some(Refusal::Outcome(outcome)) => {
                                return Ok(CompositeMergePreparation::Complete(outcome));
                            }
                            Some(Refusal::Parked(outcome)) => {
                                let policy =
                                    collection.schema().policy.as_ref().ok_or_else(|| {
                                        MergeError::MergeFailed(
                                            "a parked refusal names a collection without a policy"
                                                .into(),
                                        )
                                    })?;
                                return Ok(CompositeMergePreparation::Deferred {
                                    outcome,
                                    // A refused ancestor's own merge releases
                                    // what waits behind it, too.
                                    awaiting: Deferral::Parked {
                                        object: WaitKey::acp_object(
                                            &policy.id,
                                            &policy.resource_name,
                                            doc_id,
                                        ),
                                        refused: *cid,
                                    },
                                });
                            }
                        }
                        if let Some(preparation) = self
                            .prepare_chunk_merge(
                                super::chunk_signer::ChunkFrame {
                                    cid,
                                    block,
                                    payload,
                                    metadata,
                                    doc_id,
                                },
                                collection.schema(),
                            )
                            .await?
                        {
                            return Ok(preparation);
                        }
                    }
                }
                Judgement::Accept => {}
                Judgement::Verdict { outcome, awaiting } if !awaiting.is_empty() => {
                    return Ok(CompositeMergePreparation::Deferred {
                        outcome,
                        awaiting: Deferral::Awaiting(awaiting),
                    });
                }
                Judgement::Verdict { outcome, .. } => {
                    return Ok(CompositeMergePreparation::Complete(outcome));
                }
            }
        }

        Ok(CompositeMergePreparation::Ready(
            collection.map(Box::new),
            replica_step,
        ))
    }

    #[allow(clippy::too_many_arguments)]
    async fn process_composite_delta_locked(
        &self,
        cid: &Cid,
        block: &Block,
        payload: &defra_core::block::CompositeDeltaPayload,
        metadata: &BlockMetadata<'_>,
        from_collection: bool,
        depth: usize,
        doc_id_str: String,
    ) -> std::result::Result<MergeOutcome, MergeError> {
        let root_cid = *cid;
        let doc_id_for_index = doc_id_str.clone();
        let mut frames = vec![CompositeMergeFrame::Enter {
            cid: *cid,
            source: FrameSource::root(block, payload),
            depth,
        }];

        let mut steps = 0;
        let work_limit = self.max_merge_depth.max(1);
        while let Some(frame) = frames.pop() {
            steps += usize::from(matches!(frame, CompositeMergeFrame::Enter { .. }));
            if steps > work_limit || frames.len() > work_limit {
                return Err(MergeError::HistoryRequired);
            }
            match frame {
                CompositeMergeFrame::Enter { cid, source, depth } => {
                    let is_root = source.is_root();
                    self.ensure_merge_depth_merge(&cid, depth)?;
                    if self.has_merged_composite(&cid) {
                        if is_root {
                            return Ok(MergeOutcome::terminal_skip(MergeOutcome::ALREADY_MERGED));
                        }
                        continue;
                    }

                    let Some((block, payload)) = self.frame_block(&cid, source, metadata).await?
                    else {
                        continue;
                    };

                    match self
                        .prepare_composite_merge(
                            &cid,
                            &block,
                            &payload,
                            metadata,
                            &doc_id_str,
                            CompositeMergeMode::Standalone,
                        )
                        .await?
                    {
                        CompositeMergePreparation::Ready(collection, replica) => {
                            let heads = block.heads.clone();
                            frames.push(CompositeMergeFrame::Exit {
                                cid,
                                block,
                                payload,
                                doc_id: doc_id_str.clone(),
                                collection,
                                is_root,
                                replica,
                            });
                            if let Some(heads) = heads {
                                if heads.len().saturating_add(frames.len()) > work_limit {
                                    return Err(MergeError::HistoryRequired);
                                }
                                for parent_cid in heads.into_iter().rev() {
                                    frames.push(CompositeMergeFrame::Enter {
                                        cid: parent_cid,
                                        source: FrameSource::Parent { child_cid: cid },
                                        depth: depth + 1,
                                    });
                                }
                            }
                        }
                        CompositeMergePreparation::Complete(outcome) => {
                            if is_root || !outcome.is_terminal_skip() {
                                return Ok(outcome);
                            }
                        }
                        CompositeMergePreparation::Deferred { outcome, awaiting } => {
                            self.index_deferred(&root_cid, &doc_id_for_index, metadata, awaiting);
                            return Ok(outcome);
                        }
                    }
                }
                CompositeMergeFrame::Exit {
                    cid,
                    block,
                    payload,
                    doc_id,
                    collection,
                    is_root,
                    replica,
                } => {
                    if self.has_merged_composite(&cid) {
                        if is_root {
                            return Ok(MergeOutcome::terminal_skip(MergeOutcome::ALREADY_MERGED));
                        }
                        continue;
                    }
                    if replica == ReplicaStep::AfterGenesis {
                        return Ok(after_replica_genesis());
                    }
                    let outcome = self
                        .process_composite_delta_body(
                            &cid,
                            &block,
                            &payload,
                            metadata,
                            from_collection,
                            is_root,
                            &doc_id,
                            collection.map(|collection| *collection),
                            replica,
                        )
                        .await?;
                    if is_root || (!outcome.is_merged() && !outcome.is_terminal_skip()) {
                        return Ok(outcome);
                    }
                }
            }
        }

        Ok(MergeOutcome::terminal_skip(MergeOutcome::ALREADY_MERGED))
    }

    /// Merges one composite in its own transaction, with every key its
    /// fields decrypt with fetched before the transaction opens.
    #[allow(clippy::too_many_arguments)]
    async fn process_composite_delta_body(
        &self,
        cid: &Cid,
        block: &Block,
        payload: &defra_core::block::CompositeDeltaPayload,
        metadata: &BlockMetadata<'_>,
        from_collection: bool,
        is_root: bool,
        doc_id_str: &str,
        collection_lookup: Option<Collection>,
        replica: ReplicaStep,
    ) -> std::result::Result<MergeOutcome, MergeError> {
        self.with_merge_keys(block, Some(metadata))
            .await
            .process_composite_delta_keyed(
                cid,
                block,
                payload,
                metadata,
                from_collection,
                is_root,
                doc_id_str,
                collection_lookup,
                replica,
            )
            .await
    }

    #[allow(clippy::too_many_arguments)]
    async fn process_composite_delta_keyed(
        &self,
        cid: &Cid,
        block: &Block,
        payload: &defra_core::block::CompositeDeltaPayload,
        metadata: &BlockMetadata<'_>,
        from_collection: bool,
        is_root: bool,
        doc_id_str: &str,
        collection_lookup: Option<Collection>,
        replica: ReplicaStep,
    ) -> std::result::Result<MergeOutcome, MergeError> {
        let mut checked = metadata.clone();
        let metadata = &mut checked;
        let merged_composite_generation = self.db.merged_composite_generation();
        let txn = self.db.new_txn(false).await?;
        {
            let systemstore = txn.systemstore()?;
            if let Some(outcome) = self
                .check_replicator_grant(
                    &systemstore,
                    ReplicatorDecision::new(
                        collection_lookup.as_ref(),
                        metadata,
                        doc_id_str,
                        block.states_no_owner(),
                        &replica,
                    ),
                )
                .await?
            {
                let _ = txn.force_discard();
                return Ok(outcome);
            }
        }
        if let Some(collection) = collection_lookup.as_ref() {
            txn.validate_collection_schema_for_write(collection)
                .await
                .map_err(MergeError::Database)?;
        }
        if let Some(collection) = collection_lookup.as_ref() {
            if collection.schema().chunk_of.is_some()
                && payload.collection_version_id != collection.version_id()
            {
                let systemstore = match txn.systemstore() {
                    Ok(systemstore) => systemstore,
                    Err(e) => {
                        let _ = txn.force_discard();
                        return Err(MergeError::Database(e));
                    }
                };
                let relation = crate::chunk::replace_late::classify_chunk_version(
                    &systemstore,
                    collection.schema(),
                    &payload.collection_version_id,
                )
                .await
                .map_err(MergeError::Database)?;
                match relation {
                    crate::chunk::replace_late::ChunkVersionRelation::Active => {}
                    crate::chunk::replace_late::ChunkVersionRelation::FutureOrUnrelated => {
                        let _ = txn.force_discard();
                        return Ok(MergeOutcome::retryable_skip(
                            "chunk belongs to an unactivated embedding generation",
                        ));
                    }
                    crate::chunk::replace_late::ChunkVersionRelation::OlderGeneration
                        if payload.status != 2 =>
                    {
                        let datastore = txn.datastore().map_err(MergeError::Database)?;
                        let headstore = txn.headstore().map_err(MergeError::Database)?;
                        let batch_merged = cid_set();
                        let pending_events = SegQueue::new();
                        let pending_post_commit_actions = SegQueue::new();
                        let pending_field_block_finalizations = SegQueue::new();
                        let outcome = match self
                            .replace_late_old_gen_chunk(
                                &datastore,
                                &headstore,
                                &systemstore,
                                cid,
                                block,
                                metadata,
                                collection,
                                &batch_merged,
                                &pending_events,
                                &pending_post_commit_actions,
                                &pending_field_block_finalizations,
                            )
                            .await
                        {
                            Ok(outcome) => outcome,
                            Err(err) => {
                                let _ = txn.force_discard();
                                return Err(err);
                            }
                        };
                        drop(datastore);
                        drop(headstore);
                        drop(systemstore);
                        if !outcome.is_merged() {
                            let _ = txn.force_discard();
                            return Ok(outcome);
                        }
                        let mut events = Vec::new();
                        while let Some(event) = pending_events.pop() {
                            events.push(event.message);
                        }
                        if !events.is_empty() {
                            crate::event::emission::register_ordered_events(
                                &txn,
                                self.db.event_bus(),
                                events,
                            )
                            .map_err(MergeError::Database)?;
                        }
                        let actions =
                            drain_post_commit_actions(&txn, &pending_post_commit_actions)?;
                        txn.commit().await.map_err(MergeError::Database)?;
                        let merged_cids: Vec<_> = batch_merged.keys().collect();
                        self.record_merged_composites(
                            merged_composite_generation,
                            merged_cids.iter().copied(),
                        );
                        for merged in &merged_cids {
                            self.release_merged_composite(merged, None).await;
                        }
                        for action in actions {
                            let _ = action.run().await;
                        }
                        let mut field_cids = Vec::new();
                        while let Some(fin) = pending_field_block_finalizations.pop() {
                            field_cids.extend(fin.cids);
                        }
                        self.best_effort_finalize_linked_field_blocks(&field_cids)
                            .await;
                        return Ok(outcome);
                    }
                    crate::chunk::replace_late::ChunkVersionRelation::OlderGeneration => {}
                }
            }
        }

        let doc_short_id = {
            let collection = collection_lookup.as_ref().ok_or_else(|| {
                MergeError::MissingMetadata(format!(
                    "Collection not found for collection_version_id: {}",
                    payload.collection_version_id
                ))
            })?;
            let systemstore = match txn.systemstore() {
                Ok(systemstore) => systemstore,
                Err(e) => {
                    let _ = txn.force_discard();
                    return Err(MergeError::Database(e));
                }
            };
            match self
                .db
                .resolve_or_allocate_doc_short_id(
                    &systemstore,
                    collection.resolved_root_id(),
                    doc_id_str,
                )
                .await
            {
                Ok(short_id) => short_id,
                Err(e) => {
                    let _ = txn.force_discard();
                    return Err(MergeError::Database(e));
                }
            }
        };
        let context = CompositeMergeContext::new(
            cid,
            block,
            payload,
            metadata,
            doc_id_str,
            doc_short_id,
            collection_lookup.clone(),
            CompositeMergeMode::Standalone,
            replica,
        );
        let mut state = CompositeMergeState::default();

        let process_result: std::result::Result<Option<MergeOutcome>, MergeError> = {
            let mut datastore = match txn.datastore() {
                Ok(datastore) => datastore,
                Err(e) => {
                    let _ = txn.force_discard();
                    return Err(MergeError::Database(e));
                }
            };
            let headstore = match txn.headstore() {
                Ok(headstore) => headstore,
                Err(e) => {
                    let _ = txn.force_discard();
                    return Err(MergeError::Database(e));
                }
            };
            let systemstore = match txn.systemstore() {
                Ok(systemstore) => systemstore,
                Err(e) => {
                    let _ = txn.force_discard();
                    return Err(MergeError::Database(e));
                }
            };

            // process_linked_field_blocks validates @immutable fields BEFORE
            // persisting any field, so a rejected composite leaves no partial
            // write. A change is a deterministic content rejection: skip terminally
            // (and roll back) rather than retry.
            match self
                .process_linked_field_blocks(&mut datastore, &headstore, &context, &mut state)
                .await
            {
                Ok(Some(outcome)) => Ok(Some(outcome)),
                Ok(None) => match self
                    .persist_merged_document(&mut datastore, &systemstore, &context, &mut state)
                    .await
                {
                    Ok(Some(outcome)) => Ok(Some(outcome)),
                    Ok(None) => match self.update_heads(&headstore, &context, &mut state).await {
                        Ok(()) => self
                            .reconcile_chunks(
                                &datastore,
                                &systemstore,
                                &headstore,
                                &context,
                                &mut state,
                            )
                            .await
                            .map(|()| None),
                        Err(e) => Err(e),
                    },
                    Err(MergeError::UniqueConstraintViolation(reason)) => {
                        Ok(Some(MergeOutcome::rejected(reason)))
                    }
                    Err(e) => Err(e),
                },
                Err(MergeError::ImmutableFieldChanged(reason)) => {
                    Ok(Some(MergeOutcome::terminal_skip(reason)))
                }
                Err(e) => Err(e),
            }
        };

        match process_result {
            Ok(Some(outcome)) => {
                txn.force_discard()?;
                let applied_skip = matches!(
                    &outcome,
                    MergeOutcome::Skipped {
                        reason,
                        terminal: true,
                    } if MergeOutcome::skip_reason_is_applied(reason)
                );
                if applied_skip && !from_collection {
                    if let Some(bus) = self.db.event_bus() {
                        let merge_complete = MergeCompleteData {
                            doc_id: doc_id_str.to_string(),
                            subject_doc_id: None,
                            cid: *cid,
                            collection_id: metadata
                                .collection_id
                                .unwrap_or(&payload.collection_version_id)
                                .to_string(),
                            by_peer: metadata.sender_peer.unwrap_or("").to_string(),
                        };
                        bus.publish(Message::merge_complete(merge_complete));
                    }
                }
                Ok(outcome)
            }
            Ok(None) => {
                if let Ok(systemstore) = txn.systemstore() {
                    self.record_block_ownership(
                        &systemstore,
                        doc_id_str,
                        cid,
                        block,
                        &state.owned_field_cids,
                        &state.linked_encryption_cids,
                        &state.linked_signature_cids,
                    )
                    .await?;
                }

                let event_block = block.to_dag_cbor().map_err(|error| {
                    MergeError::BlockDecode(format!(
                        "Failed to encode merged composite update block: {}",
                        error
                    ))
                })?;
                // Resolved unique-index collisions go out ahead of the update.
                let mut committed_events: Vec<Message> = state
                    .unique_conflicts
                    .drain(..)
                    .map(Message::unique_index_conflict)
                    .collect();
                committed_events.push(Message::update(
                    Update::new(
                        doc_id_str.to_string(),
                        *cid,
                        payload.collection_version_id.clone(),
                        event_block,
                        false,
                        true,
                    )
                    .with_observation_collection_id(context.observation_collection_id()?),
                ));
                committed_events.extend(state.rebuilt_chunks.drain(..).map(Message::update));
                committed_events.push(Message::merge_complete(MergeCompleteData {
                    doc_id: doc_id_str.to_string(),
                    subject_doc_id: None,
                    cid: *cid,
                    collection_id: metadata
                        .collection_id
                        .unwrap_or(&payload.collection_version_id)
                        .to_string(),
                    by_peer: metadata.sender_peer.unwrap_or("").to_string(),
                }));
                if state.is_branchable {
                    committed_events.push(Message::merge_complete(MergeCompleteData {
                        doc_id: String::new(),
                        subject_doc_id: Some(doc_id_str.to_string()),
                        cid: *cid,
                        collection_id: metadata
                            .collection_id
                            .unwrap_or(&payload.collection_version_id)
                            .to_string(),
                        by_peer: metadata.sender_peer.unwrap_or("").to_string(),
                    }));
                }
                crate::event::emission::register_ordered_events(
                    &txn,
                    self.db.event_bus(),
                    committed_events,
                )
                .map_err(MergeError::Database)?;
                txn.force_commit().await?;

                self.best_effort_finalize_linked_field_blocks(&state.linked_field_cids)
                    .await;

                self.record_merged_composites(merged_composite_generation, [*cid]);
                self.release_merged_composite(cid, Some(block)).await;

                tracing::info!(
                    cid = %cid,
                    doc_id = %doc_id_str,
                    fields_merged = state.field_values.len(),
                    "Composite delta processed and committed successfully"
                );

                if let (Some(collection), Some(hook)) = (
                    context
                        .collection
                        .as_ref()
                        .filter(|collection| !self.is_governed(collection.schema())),
                    self.composite_merge_hook(),
                ) {
                    let relationships = self
                        .merged_relationships(collection.schema(), &state.field_values)
                        .await;
                    if let Some(action) = hook.post_commit_action(
                        doc_id_str,
                        collection.schema(),
                        metadata,
                        relationships,
                    ) {
                        if let Err(e) = action.run().await {
                            tracing::warn!(
                                cid = %cid,
                                doc_id = %doc_id_str,
                                error = %e,
                                "Post-commit composite merge action failed"
                            );
                        }
                    }
                }

                // Once per inbound head, as Go's SendUpdate after merge: the
                // parent walk merges older composites of the same document
                // first, and each would otherwise re-push the current document.
                if let Some(collection) = context.collection.as_ref().filter(|_| is_root) {
                    if let Some(action) =
                        self.se_post_commit_action(doc_id_str, collection.schema())
                    {
                        if let Err(e) = action.run().await {
                            tracing::warn!(
                                cid = %cid,
                                doc_id = %doc_id_str,
                                error = %e,
                                "Post-commit SE artifact push failed"
                            );
                        }
                    }
                }

                Ok(MergeOutcome::Merged)
            }
            Err(e) => {
                if let Err(discard_err) = txn.force_discard() {
                    tracing::error!(
                        cid = %cid,
                        discard_error = %discard_err,
                        merge_error = %e,
                        "Failed to discard transaction after composite merge error - potential resource leak"
                    );
                }
                Err(e)
            }
        }
    }

    /// Process a Composite delta within a shared transaction (batch mode).
    ///
    /// Same logic as `process_composite_delta` but:
    /// - Uses a shared transaction (no create/commit/discard)
    /// - Checks both `self.merged_composites` and `batch_merged` for dedup
    /// - Inserts into `batch_merged` on success
    /// - Collects events into `pending_events` instead of publishing
    #[allow(clippy::too_many_arguments)]
    pub(crate) async fn process_composite_delta_in_txn(
        &self,
        datastore: &NamespaceView,
        headstore: &NamespaceView,
        systemstore: &NamespaceView,
        cid: &Cid,
        block: &Block,
        payload: &defra_core::block::CompositeDeltaPayload,
        metadata: &BlockMetadata<'_>,
        from_collection: bool,
        batch_merged: &CidSet,
        _batch_merged_collections: &CidSet,
        pending_events: &SegQueue<PendingMergeEvent>,
        pending_post_commit_actions: &SegQueue<PendingPostCommitAction>,
        pending_field_block_finalizations: &SegQueue<PendingFieldBlockFinalization>,
        depth: usize,
    ) -> std::result::Result<MergeOutcome, MergeError> {
        // A reserved priority is decidable from the block alone, so judge it
        // before identity resolution can defer it and before the history walk
        // can report its ancestry as merely incomplete.
        if payload.priority == u64::MAX {
            return Err(MergeError::UnadvanceablePriority);
        }
        if self.history_mode {
            return self
                .history_turn(
                    datastore,
                    headstore,
                    systemstore,
                    cid,
                    block,
                    payload,
                    metadata,
                    from_collection,
                    batch_merged,
                    pending_events,
                    pending_post_commit_actions,
                    pending_field_block_finalizations,
                )
                .await;
        }
        self.ensure_merge_depth_merge(cid, depth)?;
        if systemstore
            .has(&super::history::state_key(cid))
            .await
            .map_err(|e| MergeError::Storage(e.to_string()))?
        {
            return Err(MergeError::HistoryRequired);
        }
        if self.has_merged_composite(cid) || Self::has_batch_merged_composite(batch_merged, cid) {
            return Ok(MergeOutcome::terminal_skip(MergeOutcome::ALREADY_MERGED));
        }

        // Every composite in a valid ancestry belongs to the root document;
        // the standalone path likewise carries one root identity through all
        // frames. Resolve it against the shared transaction so mappings staged
        // earlier in the batch are visible. Resolving every Enter frame afresh
        // turns a depth-N replay into O(N^2) ancestry reads.
        let doc_id = match self
            .resolve_composite_doc_id_in_txn(systemstore, cid, block, depth)
            .await
        {
            Ok(doc_id) => doc_id,
            Err(error) => {
                return self
                    .defer_unresolved_document(cid, block, payload, metadata, error)
                    .await;
            }
        };
        let root_cid = *cid;
        let doc_id_for_index = doc_id.clone();
        let mut block_reads = super::block_reads::BlockReads::default();
        let mut frames = vec![CompositeMergeFrame::Enter {
            cid: *cid,
            source: FrameSource::root(block, payload),
            depth,
        }];

        let mut steps = 0;
        let work_limit = self.max_merge_depth.max(1);
        while let Some(frame) = frames.pop() {
            steps += usize::from(matches!(frame, CompositeMergeFrame::Enter { .. }));
            if steps > work_limit || frames.len() > work_limit {
                return Err(MergeError::HistoryRequired);
            }
            match frame {
                CompositeMergeFrame::Enter { cid, source, depth } => {
                    let is_root = source.is_root();
                    self.ensure_merge_depth_merge(&cid, depth)?;
                    if self.has_merged_composite(&cid)
                        || Self::has_batch_merged_composite(batch_merged, &cid)
                    {
                        if is_root {
                            return Ok(MergeOutcome::terminal_skip(MergeOutcome::ALREADY_MERGED));
                        }
                        continue;
                    }

                    let Some((block, payload)) = self.frame_block(&cid, source, metadata).await?
                    else {
                        continue;
                    };
                    let doc_id = doc_id.clone();

                    if Self::composite_was_applied(systemstore, headstore, &cid, &payload, &doc_id)
                        .await?
                    {
                        if is_root {
                            return Ok(MergeOutcome::terminal_skip(MergeOutcome::ALREADY_MERGED));
                        }
                        continue;
                    }

                    match self
                        .prepare_composite_merge(
                            &cid,
                            &block,
                            &payload,
                            metadata,
                            &doc_id,
                            CompositeMergeMode::Batch,
                        )
                        .await?
                    {
                        CompositeMergePreparation::Ready(collection, replica) => {
                            let heads = block.heads.clone();
                            frames.push(CompositeMergeFrame::Exit {
                                cid,
                                block,
                                payload,
                                doc_id,
                                collection,
                                is_root,
                                replica,
                            });
                            if let Some(heads) = heads {
                                if heads.len().saturating_add(frames.len()) > work_limit {
                                    return Err(MergeError::HistoryRequired);
                                }
                                for parent_cid in heads.into_iter().rev() {
                                    frames.push(CompositeMergeFrame::Enter {
                                        cid: parent_cid,
                                        source: FrameSource::Parent { child_cid: cid },
                                        depth: depth + 1,
                                    });
                                }
                            }
                        }
                        CompositeMergePreparation::Complete(outcome) => {
                            if is_root || !outcome.is_terminal_skip() {
                                return Ok(outcome);
                            }
                        }
                        CompositeMergePreparation::Deferred { outcome, awaiting } => {
                            self.index_deferred(&root_cid, &doc_id_for_index, metadata, awaiting);
                            return Ok(outcome);
                        }
                    }
                }
                CompositeMergeFrame::Exit {
                    cid,
                    block,
                    payload,
                    doc_id,
                    collection,
                    is_root,
                    replica,
                } => {
                    if self.has_merged_composite(&cid)
                        || Self::has_batch_merged_composite(batch_merged, &cid)
                    {
                        if is_root {
                            return Ok(MergeOutcome::terminal_skip(MergeOutcome::ALREADY_MERGED));
                        }
                        continue;
                    }
                    if replica == ReplicaStep::AfterGenesis {
                        return Ok(after_replica_genesis());
                    }
                    let outcome = self
                        .process_composite_delta_in_txn_body(
                            datastore,
                            headstore,
                            systemstore,
                            &cid,
                            &block,
                            &payload,
                            metadata,
                            from_collection,
                            is_root,
                            batch_merged,
                            pending_events,
                            pending_post_commit_actions,
                            pending_field_block_finalizations,
                            &doc_id,
                            collection.map(|collection| *collection),
                            CompositeMergeMode::Batch,
                            replica,
                            &mut block_reads,
                        )
                        .await?;
                    if is_root || (!outcome.is_merged() && !outcome.is_terminal_skip()) {
                        return Ok(outcome);
                    }
                }
            }
        }

        Ok(MergeOutcome::terminal_skip(MergeOutcome::ALREADY_MERGED))
    }

    /// The wait keys this merge releases: the blocks it links and the
    /// `@immutable` fields its set applies.
    fn applied_wake_keys(
        &self,
        context: &CompositeMergeContext<'_, '_>,
        state: &CompositeMergeState,
        block: &Block,
    ) -> Vec<WaitKey> {
        let mut keys: Vec<WaitKey> = crate::merge::governance::block_link_keys(block).collect();
        let Some(collection) = context.collection.as_ref() else {
            return keys;
        };
        let schema = collection.schema();
        keys.extend(
            state
                .field_values
                .iter()
                .filter(|(name, _)| {
                    crate::merge::governance::is_immutable_scalar_field(schema, name)
                })
                .filter_map(|(name, value)| {
                    WaitKey::immutable_field(&schema.name, name, value).ok()
                }),
        );
        keys
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) async fn process_composite_delta_in_txn_body(
        &self,
        datastore: &NamespaceView,
        headstore: &NamespaceView,
        systemstore: &NamespaceView,
        cid: &Cid,
        block: &Block,
        payload: &defra_core::block::CompositeDeltaPayload,
        metadata: &BlockMetadata<'_>,
        from_collection: bool,
        is_root: bool,
        batch_merged: &CidSet,
        pending_events: &SegQueue<PendingMergeEvent>,
        pending_post_commit_actions: &SegQueue<PendingPostCommitAction>,
        pending_field_block_finalizations: &SegQueue<PendingFieldBlockFinalization>,
        doc_id_str: &str,
        collection_lookup: Option<Collection>,
        mode: CompositeMergeMode,
        replica: ReplicaStep,
        reads: &mut super::block_reads::BlockReads,
    ) -> std::result::Result<MergeOutcome, MergeError> {
        let mut checked = metadata.clone();
        let metadata = &mut checked;
        if let Some(outcome) = self
            .check_replicator_grant(
                systemstore,
                ReplicatorDecision::new(
                    collection_lookup.as_ref(),
                    metadata,
                    doc_id_str,
                    block.states_no_owner(),
                    &replica,
                ),
            )
            .await?
        {
            return Ok(outcome);
        }
        if let Some(collection) = collection_lookup.as_ref() {
            if collection.schema().chunk_of.is_some()
                && payload.collection_version_id != collection.version_id()
            {
                let relation = crate::chunk::replace_late::classify_chunk_version(
                    systemstore,
                    collection.schema(),
                    &payload.collection_version_id,
                )
                .await
                .map_err(MergeError::Database)?;
                match relation {
                    crate::chunk::replace_late::ChunkVersionRelation::Active => {}
                    crate::chunk::replace_late::ChunkVersionRelation::FutureOrUnrelated => {
                        return Ok(MergeOutcome::retryable_skip(
                            "chunk belongs to an unactivated embedding generation",
                        ));
                    }
                    crate::chunk::replace_late::ChunkVersionRelation::OlderGeneration
                        if payload.status != 2 =>
                    {
                        return self
                            .replace_late_old_gen_chunk(
                                datastore,
                                headstore,
                                systemstore,
                                cid,
                                block,
                                metadata,
                                collection,
                                batch_merged,
                                pending_events,
                                pending_post_commit_actions,
                                pending_field_block_finalizations,
                            )
                            .await;
                    }
                    crate::chunk::replace_late::ChunkVersionRelation::OlderGeneration => {}
                }
            }
        }

        let doc_short_id = {
            let collection = collection_lookup.as_ref().ok_or_else(|| {
                MergeError::MissingMetadata(format!(
                    "Collection not found for collection_version_id: {}",
                    payload.collection_version_id
                ))
            })?;
            self.db
                .resolve_or_allocate_doc_short_id(
                    systemstore,
                    collection.resolved_root_id(),
                    doc_id_str,
                )
                .await
                .map_err(MergeError::Database)?
        };
        let context = CompositeMergeContext::new(
            cid,
            block,
            payload,
            metadata,
            doc_id_str,
            doc_short_id,
            collection_lookup.clone(),
            mode,
            replica,
        );
        let mut state = CompositeMergeState {
            reads: std::mem::take(reads),
            ..CompositeMergeState::default()
        };

        let process_result: std::result::Result<Option<MergeOutcome>, MergeError> = {
            let mut datastore = datastore.clone();

            // process_linked_field_blocks validates @immutable fields BEFORE
            // persisting any field, so an immutable rejection leaves no partial
            // write in the shared batch txn and can terminally skip in place.
            // A unique-index rejection is different: it is detected AFTER
            // persist_merged_document has staged the doc in the shared txn,
            // which cannot roll back a single block — so its Rejected outcome
            // must poison the whole batch attempt. try_batch_merge discards
            // the txn and falls back to per-block processing, where the
            // standalone path's per-CID txn discards cleanly. Both are
            // deterministic content rejections, not retries.
            match self
                .process_linked_field_blocks(&mut datastore, headstore, &context, &mut state)
                .await
            {
                Ok(Some(outcome)) => Ok(Some(outcome)),
                Ok(None) => match self
                    .persist_merged_document(&mut datastore, systemstore, &context, &mut state)
                    .await
                {
                    Ok(outcome) => Ok(outcome),
                    Err(MergeError::UniqueConstraintViolation(reason)) => {
                        Ok(Some(MergeOutcome::rejected(reason)))
                    }
                    Err(e) => Err(e),
                },
                Err(MergeError::ImmutableFieldChanged(reason)) => {
                    Ok(Some(MergeOutcome::terminal_skip(reason)))
                }
                Err(e) => Err(e),
            }
        };

        let result = match process_result {
            Ok(Some(outcome)) => {
                let applied_skip = matches!(
                    &outcome,
                    MergeOutcome::Skipped {
                        reason,
                        terminal: true,
                    } if MergeOutcome::skip_reason_is_applied(reason)
                );
                if applied_skip && !from_collection {
                    let merge_complete = MergeCompleteData {
                        doc_id: doc_id_str.to_string(),
                        subject_doc_id: None,
                        cid: *cid,
                        collection_id: metadata
                            .collection_id
                            .unwrap_or(&payload.collection_version_id)
                            .to_string(),
                        by_peer: metadata.sender_peer.unwrap_or("").to_string(),
                    };
                    pending_events.push(PendingMergeEvent {
                        message: Message::merge_complete(merge_complete),
                    });
                }
                Ok(outcome)
            }
            Ok(None) => {
                self.update_heads(headstore, &context, &mut state).await?;
                self.reconcile_chunks(datastore, systemstore, headstore, &context, &mut state)
                    .await?;
                self.record_block_ownership(
                    systemstore,
                    doc_id_str,
                    cid,
                    block,
                    &state.owned_field_cids,
                    &state.linked_encryption_cids,
                    &state.linked_signature_cids,
                )
                .await?;

                batch_merged.insert(*cid, ());
                // The keys this merge wakes are taken from the values it
                // applied, not read again: a waiter filed later in the same
                // batch is still released by this commit, and no read stands
                // between the commit and the wake-up it owes.
                self.record_wakes(*cid, self.applied_wake_keys(&context, &state, block));

                if !state.linked_field_cids.is_empty() {
                    pending_field_block_finalizations.push(PendingFieldBlockFinalization {
                        cids: state.linked_field_cids.clone(),
                    });
                }

                if let (Some(collection), Some(hook)) = (
                    context
                        .collection
                        .as_ref()
                        .filter(|collection| !self.is_governed(collection.schema())),
                    self.composite_merge_hook(),
                ) {
                    let relationships = self
                        .merged_relationships(collection.schema(), &state.field_values)
                        .await;
                    if let Some(action) = hook.post_commit_action(
                        doc_id_str,
                        collection.schema(),
                        metadata,
                        relationships,
                    ) {
                        pending_post_commit_actions
                            .push(PendingPostCommitAction::async_action(action));
                    }
                }

                // Once per inbound head, as Go's SendUpdate after merge: the
                // parent walk merges older composites of the same document
                // first, and each would otherwise re-push the current document.
                if let Some(collection) = context.collection.as_ref().filter(|_| is_root) {
                    if let Some(action) =
                        self.se_post_commit_action(doc_id_str, collection.schema())
                    {
                        pending_post_commit_actions
                            .push(PendingPostCommitAction::async_action(action));
                    }
                }

                {
                    let update = Update::new(
                        doc_id_str.to_string(),
                        *cid,
                        payload.collection_version_id.clone(),
                        block.to_dag_cbor().map_err(|error| {
                            MergeError::BlockDecode(format!(
                                "Failed to encode merged composite update block: {}",
                                error
                            ))
                        })?,
                        false,
                        true,
                    )
                    .with_observation_collection_id(context.observation_collection_id()?);
                    pending_events.push(PendingMergeEvent {
                        message: Message::update(update),
                    });
                    for chunk in state.rebuilt_chunks.drain(..) {
                        pending_events.push(PendingMergeEvent {
                            message: Message::update(chunk),
                        });
                    }
                    for conflict in state.unique_conflicts.drain(..) {
                        pending_events.push(PendingMergeEvent {
                            message: Message::unique_index_conflict(conflict),
                        });
                    }

                    if !from_collection {
                        let merge_complete = MergeCompleteData {
                            doc_id: doc_id_str.to_string(),
                            subject_doc_id: None,
                            cid: *cid,
                            collection_id: metadata
                                .collection_id
                                .unwrap_or(&payload.collection_version_id)
                                .to_string(),
                            by_peer: metadata.sender_peer.unwrap_or("").to_string(),
                        };
                        pending_events.push(PendingMergeEvent {
                            message: Message::merge_complete(merge_complete),
                        });
                    }

                    if state.is_branchable {
                        let merge_complete = MergeCompleteData {
                            doc_id: String::new(),
                            subject_doc_id: Some(doc_id_str.to_string()),
                            cid: *cid,
                            collection_id: metadata
                                .collection_id
                                .unwrap_or(&payload.collection_version_id)
                                .to_string(),
                            by_peer: metadata.sender_peer.unwrap_or("").to_string(),
                        };
                        pending_events.push(PendingMergeEvent {
                            message: Message::merge_complete(merge_complete),
                        });
                    }
                }

                Ok(MergeOutcome::Merged)
            }
            Err(e) => Err(e),
        };
        *reads = state.reads;
        result
    }
}

/// A later frame of a replicated document nobody holds yet, reached before
/// its genesis merged: tried again once the genesis and its unit commit.
fn after_replica_genesis() -> MergeOutcome {
    MergeOutcome::retryable_skip(
        "replicated protected document is not yet registered; its genesis registers it first",
    )
}

/// Refuses, in a restore, a head whose ancestry resolves to another document
/// than the one its backup record names: whether the head is merged as the
/// backup says or checked as a peer's change follows from the record's
/// document, so a record naming a document the import creates must not
/// carry a head of one the node held before, and a collection record, which
/// names no document, carries no document's head at all
/// (`defra.backup.car.import.populated`). Every composite of a restored
/// head's history is written under the head's document, so each is checked.
fn restore_owns(
    metadata: &BlockMetadata<'_>,
    resolved: &str,
) -> std::result::Result<(), MergeError> {
    let claimed = metadata.doc_id.unwrap_or_default();
    match metadata.is_restore && claimed != resolved {
        true => Err(MergeError::RestoreForeignHead {
            claimed: claimed.to_owned(),
            resolved: resolved.to_owned(),
        }),
        false => Ok(()),
    }
}
