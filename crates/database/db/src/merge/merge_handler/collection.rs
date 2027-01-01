use super::batch::{PendingFieldBlockFinalization, PendingMergeEvent, PendingPostCommitAction};
use super::frame_source::FrameSource;
use super::*;

/// The links a collection block names, decoded once: the blocks that passed
/// their priority check, and the first reason one could not be judged.
#[derive(Default)]
struct JudgedLinks {
    blocks: Vec<(Cid, Block)>,
    /// Linked blocks absent locally but covered by an installed history
    /// checkpoint; checked again before a collection head is written.
    checkpoints: Vec<Cid>,
    /// Every block the walk read, the composites included, so a merge that
    /// reads any of them again reads what was judged.
    bytes: rapidhash::RapidHashMap<Cid, bytes::Bytes>,
    unjudged: Option<String>,
    missing_fields: Vec<(Cid, defra_core::block::CompositeDeltaPayload, String)>,
}

enum CollectionMergeFrame {
    Enter {
        cid: Cid,
        source: FrameSource<defra_core::block::CollectionDeltaPayload>,
        depth: usize,
    },
    Exit {
        cid: Cid,
        block: Block,
        payload: defra_core::block::CollectionDeltaPayload,
        depth: usize,
        is_root: bool,
    },
}

impl DbMergeHandler {
    fn has_merged_collection(&self, cid: &Cid) -> bool {
        self.merged_collections.contains_key(cid)
    }

    fn has_batch_merged_collection(batch_merged_collections: &CidSet, cid: &Cid) -> bool {
        batch_merged_collections.contains_key(cid)
    }

    /// Process a Collection delta from a block.
    ///
    /// Collection blocks are metadata containers that link to document composite
    /// blocks. The collection CRDT merge itself is a no-op (matching Go behavior).
    /// The real work is:
    /// 1. Process parent collection blocks from `heads`, oldest first
    /// 2. Process each linked document composite via `process_composite_delta`
    /// 3. Update the collection headstore with the new head CID
    pub async fn process_collection_delta(
        &self,
        cid: &Cid,
        block: &Block,
        payload: &defra_core::block::CollectionDeltaPayload,
        metadata: &BlockMetadata<'_>,
        depth: usize,
    ) -> crate::Result<MergeOutcome> {
        self.process_collection_delta_merge(cid, block, payload, metadata, depth)
            .await
            .map_err(crate::Error::from)
    }

    pub(crate) async fn process_collection_delta_merge(
        &self,
        cid: &Cid,
        block: &Block,
        payload: &defra_core::block::CollectionDeltaPayload,
        metadata: &BlockMetadata<'_>,
        depth: usize,
    ) -> std::result::Result<MergeOutcome, MergeError> {
        if self.retry_inputs().is_some() {
            return self
                .process_collection_delta_once(cid, block, payload, metadata, depth)
                .await;
        }
        #[cfg_attr(target_arch = "wasm32", allow(clippy::arc_with_non_send_sync))]
        let retry_inputs = Arc::new(query::prepared::PreparedInputMemo::default());
        let context = defra_core::RequestContext::default();
        loop {
            let handler = self.with_retry_inputs(Arc::clone(&retry_inputs));
            match handler
                .process_collection_delta_once(cid, block, payload, metadata, depth)
                .await
            {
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

    async fn process_collection_delta_once(
        &self,
        cid: &Cid,
        block: &Block,
        payload: &defra_core::block::CollectionDeltaPayload,
        metadata: &BlockMetadata<'_>,
        depth: usize,
    ) -> std::result::Result<MergeOutcome, MergeError> {
        let mut frames = vec![CollectionMergeFrame::Enter {
            cid: *cid,
            source: FrameSource::root(block, payload),
            depth,
        }];

        while let Some(frame) = frames.pop() {
            match frame {
                CollectionMergeFrame::Enter { cid, source, depth } => {
                    let is_root = source.is_root();
                    if let Err(error) = self.ensure_merge_depth_merge(&cid, depth) {
                        if is_root {
                            return Err(error);
                        }
                        tracing::debug!(
                            parent_cid = %cid,
                            %error,
                            "Parent collection merge failed"
                        );
                        continue;
                    }
                    if self.has_merged_collection(&cid) {
                        if is_root {
                            return Ok(MergeOutcome::terminal_skip(
                                MergeOutcome::COLLECTION_ALREADY_MERGED,
                            ));
                        }
                        continue;
                    }

                    let Some((block, payload)) = self.frame_block(&cid, source, metadata).await?
                    else {
                        continue;
                    };

                    if payload.priority == u64::MAX {
                        return Err(MergeError::UnadvanceablePriority);
                    }

                    tracing::debug!(
                        %cid,
                        schema_version = %payload.collection_version_id,
                        priority = payload.priority,
                        links_count = block.links.as_ref().map(|links| links.len()).unwrap_or(0),
                        heads_count = block.heads.as_ref().map(|heads| heads.len()).unwrap_or(0),
                        "Processing Collection delta"
                    );

                    let heads = block.heads.clone();
                    frames.push(CollectionMergeFrame::Exit {
                        cid,
                        block,
                        payload,
                        depth,
                        is_root,
                    });
                    if let Some(heads) = heads {
                        for parent_cid in heads.into_iter().rev() {
                            frames.push(CollectionMergeFrame::Enter {
                                cid: parent_cid,
                                source: FrameSource::Parent { child_cid: cid },
                                depth: depth + 1,
                            });
                        }
                    }
                }
                CollectionMergeFrame::Exit {
                    cid,
                    block,
                    payload,
                    depth,
                    is_root,
                } => {
                    if self.has_merged_collection(&cid) {
                        if is_root {
                            return Ok(MergeOutcome::terminal_skip(
                                MergeOutcome::COLLECTION_ALREADY_MERGED,
                            ));
                        }
                        continue;
                    }
                    let outcome = match self
                        .process_collection_delta_body(
                            &cid, &block, &payload, metadata, depth, is_root,
                        )
                        .await
                    {
                        Ok(outcome) => outcome,
                        // A parent's rejection must stop the walk even when the
                        // parent is not the root: the root would otherwise
                        // install a head over history this node refused.
                        Err(error @ (MergeError::HistoryRequired | MergeError::NeedsInput(_)))
                        | Err(error @ MergeError::HistoryAborted(_))
                        | Err(error @ MergeError::UnadvanceablePriority) => return Err(error),
                        Err(error) if !is_root => {
                            tracing::debug!(parent_cid = %cid, %error, "Parent collection merge failed");
                            continue;
                        }
                        Err(error) => return Err(error),
                    };
                    if is_root || (!outcome.is_merged() && !outcome.is_terminal_skip()) {
                        return Ok(outcome);
                    }
                }
            }
        }

        Ok(MergeOutcome::terminal_skip(
            MergeOutcome::COLLECTION_ALREADY_MERGED,
        ))
    }

    /// A late chunk can be handled by replacement without publishing its
    /// own CID. Neither a dedup marker nor an owner proves application.
    async fn unpublished_link(
        missing: &[(Cid, defra_core::block::CompositeDeltaPayload, String)],
        systemstore: &NamespaceView,
        headstore: &NamespaceView,
    ) -> std::result::Result<Option<String>, MergeError> {
        for (cid, payload, reason) in missing {
            let owners =
                crate::docid::map::get_doc_ids_for_block(systemstore, &cid.to_string()).await?;
            if let [doc] = owners.as_slice() {
                if Self::composite_was_applied(systemstore, headstore, cid, payload, doc).await? {
                    continue;
                }
            }
            return Ok(Some(reason.clone()));
        }
        Ok(None)
    }

    /// Check priorities in direct links and their linked fields that can be
    /// read and decoded before merging any sibling. A missing or unreadable
    /// field is unnecessary for an applied composite. A decode failure is
    /// not a missing read. Only a historical frame may merge its complete documents before
    /// a later delivery completes it (`proofs/tla/CollectionPartialAncestor.tla`).
    #[cfg(test)]
    async fn judge_linked_priorities(
        &self,
        block: &Block,
    ) -> std::result::Result<JudgedLinks, MergeError> {
        let collection_version = match &block.delta {
            CrdtDelta::Collection(payload) => payload.collection_version_id.clone(),
            _ => String::new(),
        };
        self.judge_linked_priorities_in(block, &collection_version, None, None)
            .await
    }

    async fn judge_linked_priorities_in(
        &self,
        block: &Block,
        collection_version: &str,
        claimed_collection: Option<&str>,
        system: Option<&NamespaceView>,
    ) -> std::result::Result<JudgedLinks, MergeError> {
        let mut judged = JudgedLinks::default();
        let Some(links) = &block.links else {
            return Ok(judged);
        };
        let seen_links = cid_set();
        for dag_link in links {
            if seen_links.contains_key(&dag_link.link) {
                continue;
            }
            seen_links.insert(dag_link.link, ());
            let decoded = if let Some(data) = judged.bytes.get(&dag_link.link) {
                Block::from_dag_cbor(data)
            } else {
                let data = match self.blockstore.get(&dag_link.link).await {
                    Ok(Some(data)) => data,
                    Ok(None) => {
                        let covered = match system {
                            Some(system) => {
                                checkpoint_covers_link(
                                    system,
                                    collection_version,
                                    claimed_collection,
                                    &dag_link.link,
                                )
                                .await?
                            }
                            None => {
                                let txn = self.db.new_txn(true).await?;
                                let system = txn.systemstore()?;
                                checkpoint_covers_link(
                                    &system,
                                    collection_version,
                                    claimed_collection,
                                    &dag_link.link,
                                )
                                .await?
                            }
                        };
                        if covered {
                            judged.checkpoints.push(dag_link.link);
                        } else {
                            judged.unjudged.get_or_insert_with(|| {
                                format!("linked block {} not held", dag_link.link)
                            });
                        }
                        continue;
                    }
                    Err(error) => {
                        judged.unjudged.get_or_insert_with(|| {
                            format!("linked block {} could not be read: {error}", dag_link.link)
                        });
                        continue;
                    }
                };
                // A validator that names this composite's own CID must read
                // the same bytes that passed judgment.
                let decoded = Block::from_dag_cbor(&data);
                judged.bytes.insert(dag_link.link, data);
                decoded
            };
            let Ok(linked) = decoded else {
                continue;
            };
            // A composite's own priority, and the priority of every field it
            // links, are both the block's own content: neither may merge. The
            // field bytes are kept, so the merge reads what was judged.
            if linked.delta.priority() == u64::MAX {
                return Err(MergeError::UnadvanceablePriority);
            }
            let mut missing_field = None;
            if let Some(fields) = &linked.links {
                for field in fields {
                    if judged.bytes.contains_key(&field.link) {
                        continue;
                    }
                    let field_block = match self.blockstore.get(&field.link).await {
                        Ok(Some(data)) => data,
                        Ok(None) => {
                            missing_field.get_or_insert_with(|| {
                                format!("linked field block {} not held", field.link)
                            });
                            continue;
                        }
                        Err(error) => {
                            missing_field.get_or_insert_with(|| {
                                format!(
                                    "linked field block {} could not be read: {error}",
                                    field.link
                                )
                            });
                            continue;
                        }
                    };
                    if Block::from_dag_cbor(&field_block)
                        .is_ok_and(|field| field.delta.priority() == u64::MAX)
                    {
                        return Err(MergeError::UnadvanceablePriority);
                    }
                    judged.bytes.insert(field.link, field_block);
                }
            }
            if let Some(reason) = missing_field {
                if let CrdtDelta::Composite(payload) = linked.delta {
                    judged.missing_fields.push((dag_link.link, payload, reason));
                } else {
                    judged.unjudged.get_or_insert(reason);
                }
                continue;
            }
            judged.blocks.push((dag_link.link, linked));
        }
        Ok(judged)
    }

    /// The refusal of a peer's collection block that names a `@dagless`
    /// collection, which has no head set. Both IDs are checked: the head goes to
    /// the carrier's collection when it names one, not to the block's.
    async fn refuse_dagless_collection_block(
        &self,
        cid: &Cid,
        payload: &defra_core::block::CollectionDeltaPayload,
        metadata: &BlockMetadata<'_>,
    ) -> std::result::Result<Option<MergeOutcome>, MergeError> {
        let block_id = payload.collection_version_id.as_str();
        for id in
            std::iter::once(block_id).chain(metadata.collection_id.filter(|id| *id != block_id))
        {
            let Some(collection) = self.block_collection(id, None).await? else {
                continue;
            };
            if let Err(error) = collection.schema().require_history("a merge") {
                tracing::warn!(%cid, %error, "Refusing a peer's collection block");
                return Ok(Some(MergeOutcome::rejected(error.to_string())));
            }
        }
        Ok(None)
    }

    #[allow(clippy::too_many_arguments)]
    async fn process_collection_delta_body(
        &self,
        cid: &Cid,
        block: &Block,
        payload: &defra_core::block::CollectionDeltaPayload,
        metadata: &BlockMetadata<'_>,
        depth: usize,
        is_root: bool,
    ) -> std::result::Result<MergeOutcome, MergeError> {
        if let Some(refused) = self
            .refuse_dagless_collection_block(cid, payload, metadata)
            .await?
        {
            return Ok(refused);
        }
        let JudgedLinks {
            blocks,
            bytes,
            checkpoints: checkpoint_links,
            unjudged: mut unprocessed,
            missing_fields,
        } = self
            .judge_linked_priorities_in(
                block,
                &payload.collection_version_id,
                metadata.collection_id,
                None,
            )
            .await?;
        // Preflight a mixed root before committing any sibling. This read
        // can only defer work; the head transaction checks publication again.
        if is_root && unprocessed.is_none() && !blocks.is_empty() && !missing_fields.is_empty() {
            let txn = self.db.new_txn(true).await?;
            unprocessed =
                Self::unpublished_link(&missing_fields, &txn.systemstore()?, &txn.headstore()?)
                    .await?;
        }
        if is_root {
            if let Some(reason) = unprocessed.take() {
                return Ok(MergeOutcome::retryable_skip(reason));
            }
        }
        // Process linked document composites
        let mut any_merged = false;
        let mut retryable_skip: Option<MergeOutcome> = None;
        if !blocks.is_empty() {
            let judged_handler = self.with_judged_field_blocks(bytes);
            for (link_cid, linked_block) in &blocks {
                tracing::debug!(
                    link_cid = %link_cid,
                    delta_type = ?std::mem::discriminant(&linked_block.delta),
                    "Processing linked block from Collection"
                );

                match &linked_block.delta {
                    // A restore merged every document of the collection in
                    // its own span, before the collection's blocks: a linked
                    // composite it has not merged is the history of a
                    // document purged on the exporting node, stored as plain
                    // blocks, and merging it would bring the document back
                    // (`defra.backup.car.import.faithful`).
                    CrdtDelta::Composite(_) if metadata.is_restore => {}
                    CrdtDelta::Composite(composite_payload) => {
                        tracing::debug!(
                            link_cid = %link_cid,
                            "Processing linked composite from Collection"
                        );
                        match judged_handler
                            .process_composite_delta_merge(
                                link_cid,
                                linked_block,
                                composite_payload,
                                metadata,
                                true, // from_collection: skip local collection block creation
                                depth + 1,
                            )
                            .await
                        {
                            Ok(MergeOutcome::Merged) => {
                                tracing::debug!(link_cid = %link_cid, "Composite merged successfully");
                                any_merged = true;
                            }
                            Ok(outcome) if outcome.is_terminal_skip() => {
                                tracing::debug!(
                                    link_cid = %link_cid,
                                    outcome = ?outcome,
                                    "Composite skipped"
                                );
                            }
                            Ok(outcome) => {
                                tracing::debug!(
                                    link_cid = %link_cid,
                                    outcome = ?outcome,
                                    "Composite skipped and will be retried"
                                );
                                if matches!(outcome, MergeOutcome::Yielded) {
                                    return Ok(outcome);
                                }
                                retryable_skip.get_or_insert(outcome);
                            }
                            Err(e) => {
                                if matches!(
                                    e,
                                    MergeError::HistoryRequired
                                        | MergeError::HistoryAborted(_)
                                        | MergeError::NeedsDecryptionKey(_)
                                        | MergeError::NeedsInput(_)
                                        | MergeError::UnadvanceablePriority
                                        | MergeError::DepthExceeded { .. }
                                ) {
                                    return Err(e);
                                }
                                tracing::debug!(link_cid = %link_cid, error = %e, "Composite merge failed");
                                if e.disposition() == MergeErrorDisposition::Retryable {
                                    unprocessed.get_or_insert_with(|| {
                                        format!("linked composite {link_cid} failed: {e}")
                                    });
                                }
                            }
                        }
                    }
                    other => {
                        tracing::debug!(
                            link_cid = %link_cid,
                            delta_type = ?std::mem::discriminant(other),
                            "Skipping non-composite link"
                        );
                    }
                }
            }
        }

        if let Some(outcome) = retryable_skip {
            return Ok(outcome);
        }

        // A collection block with an outstanding link must not record its
        // head. Only an incomplete root retries this delivery: an ancestor
        // is walked as context, and a CAR can be truncated at its block and
        // byte caps. Keep any fully judged documents that merged from that
        // ancestor while letting the root continue.
        if let Some(reason) = unprocessed {
            if is_root {
                return Ok(MergeOutcome::retryable_skip(reason));
            }
            tracing::debug!(
                %cid,
                reason,
                "Ancestor collection block has an unprocessed link; continuing the walk"
            );
            // The ancestor records nothing, or the Enter guard's
            // already-merged skip discharges it on a later attempt before
            // the missing link arrives, and that link is never merged. The
            // walk still continues: this outcome is what the frame loop
            // treats as finished for a non-root frame.
            if any_merged {
                return Ok(MergeOutcome::Merged);
            }
            return Ok(MergeOutcome::terminal_skip(reason));
        }

        // Update collection headstore using proper head merging.
        // Only remove heads that this block explicitly supersedes (listed in block.heads),
        // preserving concurrent branches for later merge via write_collection_block.
        let collection_id = metadata
            .collection_id
            .unwrap_or(&payload.collection_version_id);
        let collection = self.db.find_collection_by_id(collection_id)?;
        let txn = self.db.new_txn(false).await?;
        if !missing_fields.is_empty() {
            if let Some(reason) =
                Self::unpublished_link(&missing_fields, &txn.systemstore()?, &txn.headstore()?)
                    .await?
            {
                return Ok(if is_root {
                    MergeOutcome::retryable_skip(reason)
                } else if any_merged {
                    MergeOutcome::Merged
                } else {
                    MergeOutcome::terminal_skip(reason)
                });
            }
        }
        if let Some(collection) = collection.as_ref() {
            txn.validate_collection_schema_for_write(collection)
                .await
                .map_err(MergeError::Database)?;
        }
        let systemstore = txn.systemstore()?;
        for linked in checkpoint_links {
            if !checkpoint_covers_link(
                &systemstore,
                &payload.collection_version_id,
                metadata.collection_id,
                &linked,
            )
            .await?
            {
                return Ok(MergeOutcome::retryable_skip(format!(
                    "checkpoint coverage changed for linked block {linked}"
                )));
            }
        }
        let short_id =
            crate::collection::require_persisted_collection_short_id(&systemstore, collection_id)
                .await?;
        drop(systemstore);
        append_merged_collection_head(&txn.headstore()?, short_id, block, cid, payload.priority)
            .await?;
        txn.force_commit().await?;

        tracing::info!(
            cid = %cid,
            collection_id = %collection_id,
            short_id = short_id,
            any_merged = any_merged,
            "Collection delta processed"
        );

        self.merged_collections.insert(*cid, ());

        if any_merged {
            Ok(MergeOutcome::Merged)
        } else {
            Ok(MergeOutcome::terminal_skip(
                MergeOutcome::NO_LINKED_COMPOSITES_NEEDED_MERGING,
            ))
        }
    }

    /// Process a Collection delta within a shared transaction (batch mode).
    ///
    /// Same logic as `process_collection_delta` but uses a shared transaction
    /// and delegates to `process_composite_delta_in_txn` for linked composites.
    #[allow(clippy::too_many_arguments)]
    pub(crate) async fn process_collection_delta_in_txn(
        &self,
        datastore: &NamespaceView,
        headstore: &NamespaceView,
        systemstore: &NamespaceView,
        cid: &Cid,
        block: &Block,
        payload: &defra_core::block::CollectionDeltaPayload,
        metadata: &BlockMetadata<'_>,
        batch_merged: &CidSet,
        batch_merged_collections: &CidSet,
        pending_events: &SegQueue<PendingMergeEvent>,
        pending_post_commit_actions: &SegQueue<PendingPostCommitAction>,
        pending_field_block_finalizations: &SegQueue<PendingFieldBlockFinalization>,
        depth: usize,
    ) -> std::result::Result<MergeOutcome, MergeError> {
        let mut frames = vec![CollectionMergeFrame::Enter {
            cid: *cid,
            source: FrameSource::root(block, payload),
            depth,
        }];

        while let Some(frame) = frames.pop() {
            match frame {
                CollectionMergeFrame::Enter { cid, source, depth } => {
                    let is_root = source.is_root();
                    if let Err(error) = self.ensure_merge_depth_merge(&cid, depth) {
                        if is_root {
                            return Err(error);
                        }
                        tracing::debug!(
                            parent_cid = %cid,
                            %error,
                            "Parent collection merge failed in batch"
                        );
                        continue;
                    }
                    if self.has_merged_collection(&cid) {
                        if is_root {
                            return Ok(MergeOutcome::terminal_skip(
                                MergeOutcome::COLLECTION_ALREADY_MERGED,
                            ));
                        }
                        continue;
                    }
                    if Self::has_batch_merged_collection(batch_merged_collections, &cid) {
                        if is_root {
                            return Ok(MergeOutcome::terminal_skip(
                                MergeOutcome::COLLECTION_ALREADY_MERGED_IN_BATCH,
                            ));
                        }
                        continue;
                    }

                    let Some((block, payload)) = self.frame_block(&cid, source, metadata).await?
                    else {
                        continue;
                    };

                    if payload.priority == u64::MAX {
                        return Err(MergeError::UnadvanceablePriority);
                    }

                    tracing::debug!(
                        %cid,
                        schema_version = %payload.collection_version_id,
                        "Processing Collection delta in batch txn"
                    );

                    let heads = block.heads.clone();
                    frames.push(CollectionMergeFrame::Exit {
                        cid,
                        block,
                        payload,
                        depth,
                        is_root,
                    });
                    if let Some(heads) = heads {
                        for parent_cid in heads.into_iter().rev() {
                            frames.push(CollectionMergeFrame::Enter {
                                cid: parent_cid,
                                source: FrameSource::Parent { child_cid: cid },
                                depth: depth + 1,
                            });
                        }
                    }
                }
                CollectionMergeFrame::Exit {
                    cid,
                    block,
                    payload,
                    depth,
                    is_root,
                } => {
                    if self.has_merged_collection(&cid)
                        || Self::has_batch_merged_collection(batch_merged_collections, &cid)
                    {
                        if is_root {
                            return Ok(MergeOutcome::terminal_skip(
                                MergeOutcome::COLLECTION_ALREADY_MERGED,
                            ));
                        }
                        continue;
                    }
                    let outcome = match self
                        .process_collection_delta_in_txn_body(
                            datastore,
                            headstore,
                            systemstore,
                            &cid,
                            &block,
                            &payload,
                            metadata,
                            batch_merged,
                            batch_merged_collections,
                            pending_events,
                            pending_post_commit_actions,
                            pending_field_block_finalizations,
                            depth,
                            is_root,
                        )
                        .await
                    {
                        Ok(outcome) => outcome,
                        // A terminal rejection of a parent block must stop the
                        // batch even when the parent is not the root: the root
                        // would otherwise install a head over it.
                        Err(error @ (MergeError::HistoryRequired | MergeError::NeedsInput(_)))
                        | Err(error @ MergeError::HistoryAborted(_))
                        | Err(error @ MergeError::UnadvanceablePriority) => return Err(error),
                        Err(error) if !is_root => {
                            tracing::debug!(parent_cid = %cid, %error, "Parent collection merge failed in batch");
                            continue;
                        }
                        Err(error) => return Err(error),
                    };
                    if is_root || (!outcome.is_merged() && !outcome.is_terminal_skip()) {
                        return Ok(outcome);
                    }
                }
            }
        }

        Ok(MergeOutcome::terminal_skip(
            MergeOutcome::COLLECTION_ALREADY_MERGED,
        ))
    }

    #[allow(clippy::too_many_arguments)]
    async fn process_collection_delta_in_txn_body(
        &self,
        datastore: &NamespaceView,
        headstore: &NamespaceView,
        systemstore: &NamespaceView,
        cid: &Cid,
        block: &Block,
        payload: &defra_core::block::CollectionDeltaPayload,
        metadata: &BlockMetadata<'_>,
        batch_merged: &CidSet,
        batch_merged_collections: &CidSet,
        pending_events: &SegQueue<PendingMergeEvent>,
        pending_post_commit_actions: &SegQueue<PendingPostCommitAction>,
        pending_field_block_finalizations: &SegQueue<PendingFieldBlockFinalization>,
        depth: usize,
        is_root: bool,
    ) -> std::result::Result<MergeOutcome, MergeError> {
        if let Some(refused) = self
            .refuse_dagless_collection_block(cid, payload, metadata)
            .await?
        {
            return Ok(refused);
        }
        let JudgedLinks {
            blocks,
            bytes,
            // Coverage was checked against this transaction's system store.
            checkpoints: _,
            unjudged: mut unprocessed,
            missing_fields,
        } = self
            .judge_linked_priorities_in(
                block,
                &payload.collection_version_id,
                metadata.collection_id,
                Some(systemstore),
            )
            .await?;
        if unprocessed.is_none() {
            unprocessed = Self::unpublished_link(&missing_fields, systemstore, headstore).await?;
        }
        if is_root {
            if let Some(reason) = unprocessed.take() {
                return Ok(MergeOutcome::retryable_skip(reason));
            }
        }
        // Process linked document composites
        let mut any_merged = false;
        let mut retryable_skip: Option<MergeOutcome> = None;
        if !blocks.is_empty() {
            // Everything this body reads again goes through the judged bytes:
            // a link merged here must not be read a second time, and event
            // identity resolution is one of the reads.
            let judged_handler = self.with_judged_field_blocks(bytes);
            for (link_cid, linked_block) in &blocks {
                // See the non-batch path: a restore merges no linked
                // composite, so a purged document stays purged.
                if metadata.is_restore {
                    continue;
                }
                if let CrdtDelta::Composite(composite_payload) = &linked_block.delta {
                    match judged_handler
                        .process_composite_delta_in_txn(
                            datastore,
                            headstore,
                            systemstore,
                            link_cid,
                            linked_block,
                            composite_payload,
                            metadata,
                            true,
                            batch_merged,
                            batch_merged_collections,
                            pending_events,
                            pending_post_commit_actions,
                            pending_field_block_finalizations,
                            depth + 1,
                        )
                        .await
                    {
                        Ok(MergeOutcome::Merged) => {
                            let doc_id_str = judged_handler
                                .resolve_composite_doc_id_in_txn(
                                    systemstore,
                                    link_cid,
                                    linked_block,
                                    0,
                                )
                                .await?;
                            any_merged = true;
                            // Collect per-document MergeComplete event
                            let col_id = metadata
                                .collection_id
                                .unwrap_or(&payload.collection_version_id)
                                .to_string();
                            pending_events.push(PendingMergeEvent {
                                message: Message::merge_complete(MergeCompleteData {
                                    doc_id: doc_id_str,
                                    subject_doc_id: None,
                                    cid: *link_cid,
                                    collection_id: col_id,
                                    by_peer: metadata.sender_peer.unwrap_or("").to_string(),
                                }),
                            });
                        }
                        Ok(outcome) if outcome.is_terminal_skip() => {
                            let doc_id_str = judged_handler
                                .resolve_composite_doc_id_in_txn(
                                    systemstore,
                                    link_cid,
                                    linked_block,
                                    0,
                                )
                                .await?;
                            tracing::debug!(link_cid = %link_cid, outcome = ?outcome, "Composite skipped in batch");
                            let col_id = metadata
                                .collection_id
                                .unwrap_or(&payload.collection_version_id)
                                .to_string();
                            pending_events.push(PendingMergeEvent {
                                message: Message::merge_complete(MergeCompleteData {
                                    doc_id: doc_id_str,
                                    subject_doc_id: None,
                                    cid: *link_cid,
                                    collection_id: col_id,
                                    by_peer: metadata.sender_peer.unwrap_or("").to_string(),
                                }),
                            });
                        }
                        Ok(outcome) => {
                            tracing::debug!(link_cid = %link_cid, outcome = ?outcome, "Composite skipped in batch and will be retried");
                            if matches!(outcome, MergeOutcome::Yielded) {
                                return Ok(outcome);
                            }
                            retryable_skip.get_or_insert(outcome);
                        }
                        Err(e) => {
                            if matches!(
                                e,
                                MergeError::HistoryRequired
                                    | MergeError::HistoryAborted(_)
                                    | MergeError::NeedsDecryptionKey(_)
                                    | MergeError::NeedsInput(_)
                                    | MergeError::UnadvanceablePriority
                                    | MergeError::DepthExceeded { .. }
                            ) {
                                return Err(e);
                            }
                            tracing::debug!(link_cid = %link_cid, error = %e, "Composite merge failed in batch");
                            if e.disposition() == MergeErrorDisposition::Retryable {
                                unprocessed.get_or_insert_with(|| {
                                    format!("linked composite {link_cid} failed: {e}")
                                });
                            }
                        }
                    }
                }
            }
        }

        if let Some(outcome) = retryable_skip {
            return Ok(outcome);
        }

        if let Some(reason) = unprocessed {
            if is_root {
                return Ok(MergeOutcome::retryable_skip(reason));
            }
            tracing::debug!(
                %cid,
                reason,
                "Ancestor collection block has an unprocessed link; continuing the walk"
            );
            // Leave the ancestor unmarked so a later delivery of that
            // ancestor can process whatever was missing this time.
            if any_merged {
                return Ok(MergeOutcome::Merged);
            }
            return Ok(MergeOutcome::terminal_skip(reason));
        }

        // Update collection headstore using the shared headstore view
        let collection_id = metadata
            .collection_id
            .unwrap_or(&payload.collection_version_id);
        let short_id =
            crate::collection::require_persisted_collection_short_id(systemstore, collection_id)
                .await?;

        batch_merged_collections.insert(*cid, ());

        append_merged_collection_head(headstore, short_id, block, cid, payload.priority).await?;

        if any_merged {
            Ok(MergeOutcome::Merged)
        } else {
            Ok(MergeOutcome::terminal_skip(
                MergeOutcome::NO_LINKED_COMPOSITES_NEEDED_MERGING,
            ))
        }
    }
}

async fn checkpoint_covers_link(
    systemstore: &NamespaceView,
    collection_version: &str,
    claimed_collection: Option<&str>,
    linked: &Cid,
) -> std::result::Result<bool, MergeError> {
    let Some((doc, _)) =
        crate::block::compaction::compacted_document_block(systemstore, linked).await?
    else {
        return Ok(false);
    };
    let schema =
        crate::block::compaction::checkpoint_collection_schema(systemstore, collection_version)
            .await?;
    Ok(schema.is_some_and(|schema| {
        schema.root_id == doc.collection_short_id
            && claimed_collection.is_none_or(|claimed| claimed == schema.collection_id)
    }))
}

/// Add a replicated collection block to its collection's head set, in the
/// caller's transaction, as one blind merge: peers replicating siblings both
/// commit. Both merge paths call this, and a failed write fails the merge.
async fn append_merged_collection_head(
    headstore: &NamespaceView,
    short_id: u32,
    block: &Block,
    cid: &Cid,
    priority: u64,
) -> std::result::Result<(), MergeError> {
    let set = crate::block::heads::collection_set(headstore, short_id)
        .await
        .map_err(MergeError::from_storage_boundary)?;
    crate::block::heads::publish_collection_block(
        headstore,
        short_id,
        &set,
        *cid,
        priority,
        block.heads.as_deref().unwrap_or_default(),
    )
    .await
    .map_err(MergeError::from_storage_boundary)
}

#[cfg(test)]
#[path = "../../../tests/merge/collection_history_control.rs"]
mod history_control_tests;
