use super::batch::{PendingFieldBlockFinalization, PendingMergeEvent, PendingPostCommitAction};
use super::frame_source::FrameSource;
use super::*;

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

impl<S, B> DbMergeHandler<S, B>
where
    S: Store,
    B: blockstore::Blockstore,
{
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
    ) -> crate::Result<MergeOutcome>
    where
        S: 'static,
    {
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
    ) -> std::result::Result<MergeOutcome, MergeError>
    where
        S: 'static,
    {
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
    ) -> std::result::Result<MergeOutcome, MergeError>
    where
        S: 'static,
    {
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

                    let Some((block, payload)) = self.frame_block(&cid, source).await else {
                        continue;
                    };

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
                        Err(error @ (MergeError::HistoryRequired | MergeError::NeedsInput(_))) => {
                            return Err(error);
                        }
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

    #[allow(clippy::too_many_arguments)]
    async fn process_collection_delta_body(
        &self,
        cid: &Cid,
        block: &Block,
        payload: &defra_core::block::CollectionDeltaPayload,
        metadata: &BlockMetadata<'_>,
        depth: usize,
        is_root: bool,
    ) -> std::result::Result<MergeOutcome, MergeError>
    where
        S: 'static,
    {
        // Process linked document composites
        let mut any_merged = false;
        let mut retryable_skip: Option<MergeOutcome> = None;
        // A link this node could not process, where processing it later could
        // still succeed. The head must not be written and the block must not
        // be discharged while one is outstanding.
        let mut unprocessed: Option<String> = None;
        let mut checkpoint_links = Vec::new();
        if let Some(links) = &block.links {
            for dag_link in links {
                let link_cid = &dag_link.link;

                tracing::debug!(
                    collection_cid = %cid,
                    link_cid = %link_cid,
                    link_name = %dag_link.name,
                    "Processing linked block from Collection delta"
                );

                let linked_data = match self.blockstore.get(link_cid).await {
                    Ok(Some(data)) => data,
                    Ok(None) => {
                        let txn = self.db.new_txn(true).await?;
                        if checkpoint_covers_link(
                            &txn.systemstore()?,
                            &payload.collection_version_id,
                            metadata.collection_id,
                            link_cid,
                        )
                        .await?
                        {
                            checkpoint_links.push(*link_cid);
                            continue;
                        }
                        tracing::warn!(
                            link_cid = %link_cid,
                            "Linked block not found in blockstore"
                        );
                        unprocessed
                            .get_or_insert_with(|| format!("linked block {link_cid} not held"));
                        continue;
                    }
                    Err(e) => {
                        tracing::warn!(
                            link_cid = %link_cid,
                            error = %e,
                            "Failed to load linked block"
                        );
                        unprocessed.get_or_insert_with(|| {
                            format!("linked block {link_cid} could not be loaded: {e}")
                        });
                        continue;
                    }
                };

                let linked_block = match Block::from_dag_cbor(&linked_data) {
                    Ok(b) => b,
                    Err(e) => {
                        tracing::warn!(
                            link_cid = %link_cid,
                            error = %e,
                            "Failed to decode linked block"
                        );
                        continue;
                    }
                };

                tracing::debug!(
                    link_cid = %link_cid,
                    delta_type = ?std::mem::discriminant(&linked_block.delta),
                    "Processing linked block from Collection"
                );

                match &linked_block.delta {
                    CrdtDelta::Composite(composite_payload) => {
                        tracing::debug!(
                            link_cid = %link_cid,
                            "Processing linked composite from Collection"
                        );
                        match self
                            .process_composite_delta_merge(
                                link_cid,
                                &linked_block,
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

        // A head names this collection's verifiable history. Writing one while
        // a link is still unprocessed would claim history this node does not
        // hold, and the terminal skip below would discharge the block so the
        // document it named is never merged and never retried.
        //
        // Only the root is gated. Replication discharges the root, so the
        // root's completeness is what the discharge must reflect; an ancestor
        // is walked as context, and a partial DAG is an ordinary condition on
        // the receive path, where a CAR is truncated at its block and byte
        // caps. Aborting a root because a historical block is incomplete would
        // stall deep catch-up entirely. The walk already tolerates an
        // ancestor's hard errors for the same reason.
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

                    let Some((block, payload)) = self.frame_block(&cid, source).await else {
                        continue;
                    };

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
                        Err(error @ (MergeError::HistoryRequired | MergeError::NeedsInput(_))) => {
                            return Err(error);
                        }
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
        // Process linked document composites
        let mut any_merged = false;
        let mut retryable_skip: Option<MergeOutcome> = None;
        // See the non-batch path: a link that could not be processed, but
        // might be processable later, blocks both the head and the discharge.
        let mut unprocessed: Option<String> = None;
        if let Some(links) = &block.links {
            for dag_link in links {
                let link_cid = &dag_link.link;

                let linked_data = match self.blockstore.get(link_cid).await {
                    Ok(Some(data)) => data,
                    Ok(None) => {
                        if checkpoint_covers_link(
                            systemstore,
                            &payload.collection_version_id,
                            metadata.collection_id,
                            link_cid,
                        )
                        .await?
                        {
                            continue;
                        }
                        unprocessed
                            .get_or_insert_with(|| format!("linked block {link_cid} not held"));
                        continue;
                    }
                    Err(e) => {
                        unprocessed.get_or_insert_with(|| {
                            format!("linked block {link_cid} could not be loaded: {e}")
                        });
                        continue;
                    }
                };

                let linked_block = match Block::from_dag_cbor(&linked_data) {
                    Ok(b) => b,
                    Err(_) => continue,
                };

                if let CrdtDelta::Composite(composite_payload) = &linked_block.delta {
                    match self
                        .process_composite_delta_in_txn(
                            datastore,
                            headstore,
                            systemstore,
                            link_cid,
                            &linked_block,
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
                            let doc_id_str = self
                                .resolve_composite_doc_id_in_txn(
                                    systemstore,
                                    link_cid,
                                    &linked_block,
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
                            let doc_id_str = self
                                .resolve_composite_doc_id_in_txn(
                                    systemstore,
                                    link_cid,
                                    &linked_block,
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
            // As in the single-block walk: an unprocessed ancestor writes no
            // head and marks nothing merged, so the root's later retry can
            // still walk it once the missing link has arrived.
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
