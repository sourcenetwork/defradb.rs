//! Event handlers for the replication loop.

use blockstore::Blockstore;
use cid::Cid;

use super::config::ReplicationConfig;
use super::result::ReplicationResult;
use crate::sync::coordinator::dag_context::DagFetchContext;
use crate::sync::coordinator::dag_fetcher::SELECTIVE_FETCH_BATCH_SIZE;
use crate::sync::coordinator::SyncCoordinator;
use crate::sync::manager::links::find_all_missing_links;
use crate::sync::manager::SyncEvent;
use crate::sync::merge::{
    BlockMetadata, MergeBlock, MergeErrorDisposition, MergeHandler, MergeOutcome,
    RecoveredBlockMetadata,
};
use crate::sync::SyncDiagnostics;
use crate::transport::P2PTransport;
use rapidhash::HashSetExt;

pub(super) struct DagFetchRequest {
    root_cid: Cid,
    missing: Vec<Cid>,
    providers: Vec<String>,
    doc_id: String,
    collection_id: String,
    creator: String,
    sender_peer: Option<String>,
    is_explicit_replicator: bool,
    explicit_replay_authorization: Option<crate::ExplicitReplayAuthorization>,
    peer_permit: crate::sync::DagFetchPeerPermit,
}

struct MergeEventMetadata {
    cid: Cid,
    doc_id: String,
    collection_id: String,
    creator: String,
    sender_peer: Option<String>,
    is_explicit_replicator: bool,
    explicit_replay_authorization: Option<crate::ExplicitReplayAuthorization>,
}

fn merge_block_from_metadata(
    cid: Cid,
    block_data: bytes::Bytes,
    metadata: &BlockMetadata<'_>,
) -> Option<MergeBlock> {
    Some(MergeBlock {
        cid,
        block_data,
        doc_id: metadata.doc_id?.to_string(),
        collection_id: metadata.collection_id?.to_string(),
        creator: metadata.creator?.to_string(),
        sender_peer: metadata.sender_peer.map(str::to_string),
        is_explicit_replicator: metadata.is_explicit_replicator,
        explicit_replay_authorization: metadata.explicit_replay_authorization.clone(),
        verified_creator: metadata.verified_creator.clone(),
    })
}

async fn merge_error_result<B, T, H>(
    coordinator: &SyncCoordinator<B, T>,
    handler: &H,
    cid: Cid,
    doc_id: &str,
    collection_id: &str,
    error: H::Error,
) -> ReplicationResult
where
    B: Blockstore + 'static,
    T: P2PTransport,
    H: MergeHandler + ?Sized + 'static,
{
    let reason = error.to_string();
    if handler.error_disposition(&error) == MergeErrorDisposition::Terminal {
        coordinator.quarantine_pending_dag(&cid, &reason).await;
        ReplicationResult::Quarantined {
            cid,
            doc_id: doc_id.to_string(),
            collection_id: collection_id.to_string(),
            reason,
        }
    } else {
        ReplicationResult::Failed { cid, error: reason }
    }
}

fn recovered_metadata_error(cid: Cid, details: impl Into<String>) -> ReplicationResult {
    ReplicationResult::Failed {
        cid,
        error: format!("Recovery metadata incomplete: {}", details.into()),
    }
}

/// Forward a root merged here to this node's replicators.
///
/// Match Go's post-merge Update -> SendUpdate replicator fanout: once this
/// node has merged the complete DAG it may become the authenticated serving
/// origin for its configured downstream replicators. This is independent of
/// optional gossip rebroadcast, which remains disabled in production for
/// stage 3. The replicators' durable markers must exist before the root is
/// marked merged, because the mark discharges the root's upstream pending
/// record; a forward that fails leaves the root unmarked, and so still owed
/// to the next re-drive of it. Returns the failure's result, if the forward
/// failed.
async fn forward_merged<B, T>(
    coordinator: &SyncCoordinator<B, T>,
    cid: Cid,
    block_data: &[u8],
    doc_id: &str,
    collection_id: &str,
    creator: &str,
) -> Option<ReplicationResult>
where
    B: Blockstore + 'static,
    T: P2PTransport,
{
    if collection_id.is_empty() {
        return None;
    }
    coordinator
        .push_to_replicators_with_creator(
            &cid,
            block_data,
            doc_id,
            collection_id,
            (!creator.is_empty()).then_some(creator),
        )
        .await
        .err()
        .map(|error| ReplicationResult::MergedButBroadcastFailed {
            cid,
            doc_id: doc_id.to_string(),
            collection_id: collection_id.to_string(),
            broadcast_error: error.to_string(),
        })
}

/// Whether a terminal skip still owes the root's forward: the database holds
/// the root, and the root is not marked merged. The mark follows a durable
/// forward, so such a root may have merged here, in this process or before a
/// restart, without its forward. An unreadable merged bit counts as owed.
async fn forward_owed<B, T>(coordinator: &SyncCoordinator<B, T>, cid: &Cid, reason: &str) -> bool
where
    B: Blockstore + 'static,
    T: P2PTransport,
{
    MergeOutcome::skip_reason_is_applied(reason)
        && !matches!(coordinator.is_merged(cid).await, Ok(true))
}

/// Forward a root merged here, then mark it merged. Returns the failure's
/// result, if either step failed.
async fn forward_then_mark<B, T>(
    coordinator: &SyncCoordinator<B, T>,
    cid: Cid,
    block_data: &[u8],
    doc_id: &str,
    collection_id: &str,
    creator: &str,
) -> Option<ReplicationResult>
where
    B: Blockstore + 'static,
    T: P2PTransport,
{
    if let Some(failure) =
        forward_merged(coordinator, cid, block_data, doc_id, collection_id, creator).await
    {
        return Some(failure);
    }
    coordinator.mark_as_merged(&cid).await.err().map(|error| {
        ReplicationResult::MergedButNotMarked {
            cid,
            error: error.to_string(),
        }
    })
}

/// Handle a DagNeedsFetch event by initiating a block sync.
pub(super) async fn handle_dag_needs_fetch<B, T>(
    coordinator: &SyncCoordinator<B, T>,
    request: DagFetchRequest,
) -> ReplicationResult
where
    B: Blockstore + 'static,
    T: P2PTransport,
{
    let DagFetchRequest {
        root_cid,
        missing,
        providers,
        doc_id,
        collection_id,
        creator,
        sender_peer,
        is_explicit_replicator,
        explicit_replay_authorization,
        peer_permit,
    } = request;

    tracing::debug!(
        cid = %root_cid,
        missing_count = missing.len(),
        provider_count = providers.len(),
        "Initiating block-sync fetch for missing blocks"
    );

    if let Some(source_peer) = sender_peer {
        tracing::debug!(
            cid = %root_cid,
            source_peer = %source_peer,
            "Using poll-based DAG fetcher for push-driven DAG recovery"
        );

        let transport = coordinator.transport().clone();
        let blockstore = coordinator.blockstore().clone();
        let event_tx = coordinator.manager().event_sender();
        let limiter = coordinator.dag_fetch_limiter();
        let diagnostics = coordinator.manager().diagnostics();
        let slot_peer = source_peer.clone();
        let source_peer = crate::transport::PeerId::new(source_peer);
        let alternate_providers: Vec<crate::transport::PeerId> = providers
            .into_iter()
            .map(crate::transport::PeerId::new)
            .collect();
        // Discovery from the whole DAG happens inside the fetch, after it drops
        // this permit and walks the root itself: one walk, and no stale answer.
        // The reservation is released here, before any handler-side I/O: the
        // haves read below can walk stored ancestors, and another root of this
        // peer should not wait behind it.
        let mut peer_permit = peer_permit;
        drop(peer_permit.take());
        let haves = coordinator.document_haves(&doc_id).await;
        let context = DagFetchContext::new(doc_id, collection_id, creator, source_peer)
            .with_peer_state(coordinator.manager().peer_state_arc())
            .with_haves(haves)
            .with_alternate_providers(alternate_providers)
            .with_explicit_replicator(is_explicit_replicator)
            .with_explicit_replay_authorization(explicit_replay_authorization)
            .with_pending_lease(coordinator.manager().pending_dag_lease(root_cid))
            .with_peer_permit(peer_permit)
            .with_block_sync_completions(coordinator.manager().block_sync_completion_tracker())
            .with_block_sync_timeout(coordinator.block_sync_timeout())
            .with_rooted_provider_discovery();

        let attempt = context.clone();
        coordinator.spawn_pending_dag_fetch_task(
            root_cid,
            Some(&slot_peer),
            "pushlog_fetch_dag",
            async move {
                let (end, sample) = crate::sync::coordinator::dag_fetcher::poll_fetch_dag(
                    transport,
                    blockstore,
                    event_tx,
                    root_cid,
                    context,
                    limiter,
                    diagnostics,
                )
                .await;
                attempt.finish_clock_attempt(end, sample);
            },
        );

        return ReplicationResult::DagFetchStarted { root_cid };
    }

    // Legacy pending records may not name an origin provider and therefore
    // use transport-native block sync rather than a retained poll-fetch task.
    // Release the clock's task reservation before handing ownership to that
    // query; current PushLog registrations always take the source-peer path.
    coordinator.release_pending_dag_fetch_reservation(&root_cid);

    // One query owns one selective batch. Its completion checks the stored
    // DAG again; only the pending clock dispatches the next batch. In
    // particular, don't keep requesting a stale resident prefix after ingest.
    let blockstore = coordinator.blockstore();
    let diagnostics = coordinator.manager().diagnostics();
    let mut missing = missing;
    missing.truncate(SELECTIVE_FETCH_BATCH_SIZE);
    if let Ok(Some(data)) = blockstore.get(&root_cid).await {
        if let Ok(walk) = find_all_missing_links(blockstore.as_ref(), &data, &diagnostics).await {
            if walk.is_empty() {
                // Reuse the completed walk, including the normal clock fallback.
                return match coordinator.manager().pending_walk_complete(&root_cid) {
                    Ok(_) => ReplicationResult::Skipped {
                        cid: root_cid,
                        doc_id,
                        collection_id,
                        reason: "No missing links to fetch".to_string(),
                        terminal: false,
                    },
                    Err(error) => ReplicationResult::Failed {
                        cid: root_cid,
                        error: error.to_string(),
                    },
                };
            }
            if walk.len() > SELECTIVE_FETCH_BATCH_SIZE {
                missing.clear();
                missing.extend(walk.into_iter().take(SELECTIVE_FETCH_BATCH_SIZE));
            } else {
                missing = walk;
            }
        }
    }
    let mut providers = providers;
    for provider in coordinator.manager().get_providers_for_cids(&missing) {
        if !providers.contains(&provider) {
            providers.push(provider);
        }
    }

    // Convert string peer IDs to transport PeerIds.
    // If the provider list is empty, fall back to all connected transport peers.
    let transport_providers: Vec<crate::transport::PeerId> = if providers.is_empty() {
        match coordinator.transport().connected_peers().await {
            Ok(peers) => peers,
            Err(e) => {
                tracing::warn!(
                    cid = %root_cid,
                    error = %e,
                    "Failed to list connected peers as block-sync fetch providers"
                );
                Vec::new()
            }
        }
    } else {
        providers
            .into_iter()
            .map(crate::transport::PeerId::new)
            .collect()
    };

    // Start block sync via transport
    match coordinator
        .transport()
        .sync_blocks(root_cid, transport_providers, missing)
        .await
    {
        Ok(query_id) => {
            // Register the query so we can track completion
            if let Some(completion) = coordinator.manager().register_query(query_id, root_cid) {
                let result = match completion {
                    crate::sync::manager::FetchCompletion::Success => {
                        coordinator
                            .handle_block_sync_complete(query_id, Ok(()), None)
                            .await
                    }
                    crate::sync::manager::FetchCompletion::Failure(cause) => {
                        coordinator
                            .handle_block_sync_complete(query_id, Err(cause), None)
                            .await
                    }
                    crate::sync::manager::FetchCompletion::Deferred => {
                        coordinator.handle_block_sync_deferred(query_id).await
                    }
                    crate::sync::manager::FetchCompletion::ProviderBusy => {
                        coordinator.handle_block_sync_provider_busy(query_id).await
                    }
                    crate::sync::manager::FetchCompletion::SizeLimit(cid) => {
                        coordinator.handle_car_size_limit(query_id, cid).await
                    }
                };
                if let Err(error) = result {
                    tracing::warn!(
                        query_id = query_id.0,
                        cid = %root_cid,
                        error = %error,
                        "Failed to consume block-sync completion that preceded query registration"
                    );
                }
            }
            ReplicationResult::BlockSyncFetchStarted { root_cid, query_id }
        }
        Err(e) => {
            tracing::warn!(
                cid = %root_cid,
                error = %e,
                "Failed to start block-sync fetch"
            );
            ReplicationResult::Failed {
                cid: root_cid,
                error: format!("Failed to start block-sync fetch: {}", e),
            }
        }
    }
}

/// Handle a BlockReceived event.
pub(super) async fn handle_block_received<B, T, H>(
    coordinator: &SyncCoordinator<B, T>,
    handler: &H,
    config: &ReplicationConfig,
    cid: Cid,
    metadata: BlockMetadata<'_>,
) -> ReplicationResult
where
    B: Blockstore + 'static,
    T: P2PTransport,
    H: MergeHandler + ?Sized + 'static,
{
    // Load block from blockstore
    let _pending_owner = coordinator.pending_dag_merge_guard(cid);
    let _turn = coordinator
        .manager()
        .consume_pending_merge_continuation(&cid);
    let block_data = match coordinator.blockstore().get(&cid).await {
        Ok(Some(data)) => data,
        Ok(None) => {
            return ReplicationResult::Failed {
                cid,
                error: "Block not found in blockstore".to_string(),
            }
        }
        Err(e) => {
            return ReplicationResult::Failed {
                cid,
                error: format!("Failed to load block: {}", e),
            }
        }
    };

    let recovered_metadata: Option<RecoveredBlockMetadata>;
    let metadata = if metadata.is_recovery && metadata.is_incomplete() {
        let recovered = match handler.recover_block_metadata(&cid, &block_data).await {
            Ok(Some(recovered)) if recovered.is_complete() => recovered,
            Ok(Some(recovered)) => {
                return recovered_metadata_error(
                    cid,
                    format!(
                        "handler returned doc_id='{}', collection_id='{}', creator='{}'",
                        recovered.doc_id, recovered.collection_id, recovered.creator
                    ),
                )
            }
            Ok(None) => {
                return recovered_metadata_error(cid, "handler did not return recovered metadata")
            }
            Err(error) => {
                return merge_error_result(coordinator, handler, cid, "", "", error).await
            }
        };
        recovered_metadata = Some(recovered);
        let recovered = recovered_metadata
            .as_ref()
            .expect("recovered metadata was just stored");
        BlockMetadata::recovered(
            &recovered.doc_id,
            &recovered.collection_id,
            &recovered.creator,
            recovered.verified_creator.clone(),
        )
    } else {
        metadata
    };

    // Extract identifiers before validation so terminal authorization errors
    // can use the same durable quarantine path as merge errors.
    let doc_id_for_result = metadata.doc_id.unwrap_or("").to_string();
    let collection_id_for_result = metadata.collection_id.unwrap_or("").to_string();
    let collection_id_for_broadcast = metadata.collection_id.unwrap_or("");
    let creator_for_forward = metadata.creator.unwrap_or("").to_string();

    if metadata.explicit_replay_authorization.is_some() {
        let Some(block) = merge_block_from_metadata(cid, block_data.clone(), &metadata) else {
            return ReplicationResult::Failed {
                cid,
                error: "Explicit replay authorization requires complete block metadata".to_string(),
            };
        };
        if let Err(error) = handler
            .validate_authorization(block.explicit_replay_authorization.as_ref(), &block)
            .await
        {
            return merge_error_result(
                coordinator,
                handler,
                cid,
                &doc_id_for_result,
                &collection_id_for_result,
                error,
            )
            .await;
        }
    }

    let sender_peer = metadata.sender_peer;

    // Delegate merge to handler
    match handler
        .handle_block(&cid, &block_data, metadata.clone())
        .await
    {
        Ok(MergeOutcome::Merged) => {
            if let Some(peer_id) = sender_peer {
                coordinator.peer_state().record_block_received(peer_id);
            }
            if let Some(result) = forward_then_mark(
                coordinator,
                cid,
                &block_data,
                &doc_id_for_result,
                collection_id_for_broadcast,
                &creator_for_forward,
            )
            .await
            {
                return result;
            }
            crate::model_trace!(Merge {
                doc: &doc_id_for_result,
                head: cid.to_string(),
            });

            // Optionally re-broadcast (skip if metadata incomplete - can't broadcast without doc/collection IDs)
            if config.rebroadcast_on_merge && !collection_id_for_broadcast.is_empty() {
                match coordinator
                    .broadcast_local_update(
                        &cid,
                        &block_data,
                        &doc_id_for_result,
                        collection_id_for_broadcast,
                    )
                    .await
                {
                    Ok(
                        crate::sync::BroadcastResult::Success
                        | crate::sync::BroadcastResult::NoSubscribers,
                    ) => {
                        // Both topics succeeded, or had no one to reach - nothing to report
                    }
                    Ok(crate::sync::BroadcastResult::PartialDocumentOnly {
                        collection_error_is_no_topic_peer: true,
                        ..
                    }) => {
                        // The collection topic had no peer to reach, which Go
                        // publishes to no one without an error.
                    }
                    Ok(crate::sync::BroadcastResult::PartialDocumentOnly {
                        collection_error,
                        ..
                    }) => {
                        // Partial success - return distinct result so callers know
                        return ReplicationResult::MergedButBroadcastFailed {
                            cid,
                            doc_id: doc_id_for_result,
                            collection_id: collection_id_for_result,
                            broadcast_error: format!(
                                "Partial: document topic succeeded but collection topic failed: {}",
                                collection_error
                            ),
                        };
                    }
                    Ok(crate::sync::BroadcastResult::PartialCollectionOnly {
                        document_error_is_no_topic_peer: true,
                        ..
                    }) => {
                        // The document topic had no peer to reach, which Go
                        // publishes to no one without an error.
                    }
                    Ok(crate::sync::BroadcastResult::PartialCollectionOnly {
                        document_error,
                        ..
                    }) => {
                        // Partial success - return distinct result so callers know
                        return ReplicationResult::MergedButBroadcastFailed {
                            cid,
                            doc_id: doc_id_for_result,
                            collection_id: collection_id_for_result,
                            broadcast_error: format!(
                                "Partial: collection topic succeeded but document topic failed: {}",
                                document_error
                            ),
                        };
                    }
                    Err(e) => {
                        // Total failure - return a distinct result
                        return ReplicationResult::MergedButBroadcastFailed {
                            cid,
                            doc_id: doc_id_for_result,
                            collection_id: collection_id_for_result,
                            broadcast_error: e.to_string(),
                        };
                    }
                }
            }

            ReplicationResult::Merged {
                cid,
                doc_id: doc_id_for_result,
                collection_id: collection_id_for_result,
            }
        }
        Ok(MergeOutcome::Yielded) => {
            if !coordinator.manager().continue_merge(&cid, Some(&metadata)) {
                return ReplicationResult::Failed {
                    cid,
                    error: "merge continuation capacity reached".into(),
                };
            }
            ReplicationResult::Skipped {
                cid,
                doc_id: doc_id_for_result,
                collection_id: collection_id_for_result,
                reason: "merge work budget yielded".to_string(),
                terminal: false,
            }
        }
        Ok(MergeOutcome::Skipped { reason, terminal }) => {
            if terminal {
                let failed = if forward_owed(coordinator, &cid, &reason).await {
                    forward_then_mark(
                        coordinator,
                        cid,
                        &block_data,
                        &doc_id_for_result,
                        collection_id_for_broadcast,
                        &creator_for_forward,
                    )
                    .await
                } else {
                    coordinator.mark_as_merged(&cid).await.err().map(|e| {
                        ReplicationResult::MergedButNotMarked {
                            cid,
                            error: format!("skipped but failed to mark: {}", e),
                        }
                    })
                };
                if let Some(result) = failed {
                    return result;
                }
            }

            ReplicationResult::Skipped {
                cid,
                doc_id: doc_id_for_result,
                collection_id: collection_id_for_result,
                reason,
                terminal,
            }
        }
        Ok(MergeOutcome::Rejected { reason }) => {
            if let Some(peer_id) = sender_peer {
                coordinator
                    .peer_state()
                    .record_block_failed(peer_id, format!("quarantined: {reason}"));
            }
            coordinator.quarantine_pending_dag(&cid, &reason).await;

            ReplicationResult::Quarantined {
                cid,
                doc_id: doc_id_for_result,
                collection_id: collection_id_for_result,
                reason,
            }
        }
        Ok(_) => ReplicationResult::Failed {
            cid,
            error: "unsupported merge outcome".to_string(),
        },
        Err(error) => {
            if let Some(peer_id) = sender_peer {
                coordinator
                    .peer_state()
                    .record_block_failed(peer_id, error.to_string());
            }
            merge_error_result(
                coordinator,
                handler,
                cid,
                &doc_id_for_result,
                &collection_id_for_result,
                error,
            )
            .await
        }
    }
}

/// Returns true if this event type can be batch-merged.
pub(super) fn is_mergeable_event(event: &SyncEvent) -> bool {
    matches!(
        event,
        SyncEvent::BlockReceived { .. } | SyncEvent::DagReady { .. }
    )
}

fn event_merge_cid(event: &SyncEvent) -> Option<Cid> {
    match event {
        SyncEvent::BlockReceived { cid, .. } => Some(*cid),
        SyncEvent::DagReady { root_cid, .. } => Some(*root_cid),
        _ => None,
    }
}

async fn skipped_if_already_merged<B, T>(
    coordinator: &SyncCoordinator<B, T>,
    event: &SyncEvent,
    cid: Cid,
) -> Option<ReplicationResult>
where
    B: Blockstore + 'static,
    T: P2PTransport,
{
    match coordinator.reconcile_merged_pending(&cid).await {
        Ok(false) => None,
        Ok(true) => match event {
            SyncEvent::BlockReceived {
                doc_id,
                collection_id,
                ..
            } => Some(already_merged_result(cid, doc_id, collection_id)),
            SyncEvent::DagReady {
                root_cid,
                doc_id,
                collection_id,
                ..
            } => Some(already_merged_result(*root_cid, doc_id, collection_id)),
            _ => None,
        },
        Err(error) => Some(ReplicationResult::Failed {
            cid,
            error: error.to_string(),
        }),
    }
}

fn already_merged_result(cid: Cid, doc_id: &str, collection_id: &str) -> ReplicationResult {
    ReplicationResult::Skipped {
        cid,
        doc_id: doc_id.to_string(),
        collection_id: collection_id.to_string(),
        reason: MergeOutcome::ALREADY_MERGED.to_string(),
        terminal: true,
    }
}

/// Extract merge block metadata from a SyncEvent.
fn event_to_merge_metadata(event: &SyncEvent) -> MergeEventMetadata {
    match event {
        SyncEvent::BlockReceived {
            cid,
            doc_id,
            collection_id,
            creator,
            sender_peer,
            is_explicit_replicator,
            explicit_replay_authorization,
            ..
        } => MergeEventMetadata {
            cid: *cid,
            doc_id: doc_id.clone(),
            collection_id: collection_id.clone(),
            creator: creator.clone(),
            sender_peer: sender_peer.clone(),
            is_explicit_replicator: *is_explicit_replicator,
            explicit_replay_authorization: explicit_replay_authorization.clone(),
        },
        SyncEvent::DagReady {
            root_cid,
            doc_id,
            collection_id,
            creator,
            sender_peer,
            is_explicit_replicator,
            explicit_replay_authorization,
            ..
        } => MergeEventMetadata {
            cid: *root_cid,
            doc_id: doc_id.clone(),
            collection_id: collection_id.clone(),
            creator: creator.clone(),
            sender_peer: sender_peer.clone(),
            is_explicit_replicator: *is_explicit_replicator,
            explicit_replay_authorization: explicit_replay_authorization.clone(),
        },
        _ => unreachable!("is_mergeable_event should have filtered this"),
    }
}

/// Process a batch of merge-eligible events using handle_block_batch().
///
/// Loads block data from the blockstore, delegates batch merge to the handler,
/// then batch-marks successful merges in a single transaction.
pub(super) async fn process_merge_batch<B, T, H>(
    coordinator: &SyncCoordinator<B, T>,
    events: Vec<SyncEvent>,
    handler: &H,
    config: &ReplicationConfig,
) -> Vec<ReplicationResult>
where
    B: Blockstore + 'static,
    T: P2PTransport,
    H: MergeHandler + ?Sized + 'static,
{
    let mut merge_blocks = Vec::with_capacity(events.len());
    let mut results = Vec::new();
    let _pending_owners: Vec<_> = events
        .iter()
        .filter_map(event_merge_cid)
        .map(|cid| {
            let owner = coordinator.pending_dag_merge_guard(cid);
            let turn = coordinator
                .manager()
                .consume_pending_merge_continuation(&cid);
            (owner, turn)
        })
        .collect();

    // Load block data for each event from blockstore
    for event in &events {
        let MergeEventMetadata {
            cid,
            doc_id,
            collection_id,
            creator,
            sender_peer,
            is_explicit_replicator,
            explicit_replay_authorization,
        } = event_to_merge_metadata(event);

        match coordinator.blockstore().get(&cid).await {
            Ok(Some(data)) => {
                let block = MergeBlock {
                    cid,
                    block_data: data,
                    doc_id,
                    collection_id,
                    creator,
                    sender_peer,
                    is_explicit_replicator,
                    explicit_replay_authorization,
                    verified_creator: None,
                };

                if let Err(error) = handler
                    .validate_authorization(block.explicit_replay_authorization.as_ref(), &block)
                    .await
                {
                    results.push(
                        merge_error_result(
                            coordinator,
                            handler,
                            cid,
                            &block.doc_id,
                            &block.collection_id,
                            error,
                        )
                        .await,
                    );
                    continue;
                }

                merge_blocks.push(block);
            }
            Ok(None) => {
                results.push(ReplicationResult::Failed {
                    cid,
                    error: "Block not found in blockstore".to_string(),
                });
            }
            Err(e) => {
                results.push(ReplicationResult::Failed {
                    cid,
                    error: format!("Failed to load block: {}", e),
                });
            }
        }
    }

    if merge_blocks.is_empty() {
        return results;
    }

    // Call handler.handle_block_batch()
    let batch_result_start = results.len();
    let batch_results = handler.handle_block_batch(&merge_blocks).await;

    for (block, result) in merge_blocks.iter().zip(batch_results) {
        match result {
            Ok(MergeOutcome::Merged) => {
                if let Some(peer_id) = &block.sender_peer {
                    coordinator.peer_state().record_block_received(peer_id);
                }
                results.push(ReplicationResult::Merged {
                    cid: block.cid,
                    doc_id: block.doc_id.clone(),
                    collection_id: block.collection_id.clone(),
                });
            }
            Ok(MergeOutcome::Yielded) => {
                let mut metadata = BlockMetadata::normal(
                    &block.doc_id,
                    &block.collection_id,
                    &block.creator,
                    block.sender_peer.as_deref(),
                    block.is_explicit_replicator,
                );
                metadata.explicit_replay_authorization =
                    block.explicit_replay_authorization.clone();
                if !coordinator
                    .manager()
                    .continue_merge(&block.cid, Some(&metadata))
                {
                    results.push(ReplicationResult::Failed {
                        cid: block.cid,
                        error: "merge continuation capacity reached".into(),
                    });
                    continue;
                }
                results.push(ReplicationResult::Skipped {
                    cid: block.cid,
                    doc_id: block.doc_id.clone(),
                    collection_id: block.collection_id.clone(),
                    reason: "merge work budget yielded".to_string(),
                    terminal: false,
                });
            }
            Ok(MergeOutcome::Skipped { reason, terminal }) => {
                results.push(ReplicationResult::Skipped {
                    cid: block.cid,
                    doc_id: block.doc_id.clone(),
                    collection_id: block.collection_id.clone(),
                    reason,
                    terminal,
                });
            }
            Ok(MergeOutcome::Rejected { reason }) => {
                if let Some(peer_id) = &block.sender_peer {
                    coordinator
                        .peer_state()
                        .record_block_failed(peer_id, format!("quarantined: {reason}"));
                }
                // Deliberately NOT added to merged_cids: quarantine leaves
                // the block unmerged (see `quarantine_pending_dag`).
                coordinator
                    .quarantine_pending_dag(&block.cid, &reason)
                    .await;

                results.push(ReplicationResult::Quarantined {
                    cid: block.cid,
                    doc_id: block.doc_id.clone(),
                    collection_id: block.collection_id.clone(),
                    reason,
                });
            }
            Ok(_) => {
                results.push(ReplicationResult::Failed {
                    cid: block.cid,
                    error: "unsupported merge outcome".to_string(),
                });
            }
            Err(error) => {
                if let Some(peer_id) = &block.sender_peer {
                    coordinator
                        .peer_state()
                        .record_block_failed(peer_id, error.to_string());
                }
                results.push(
                    merge_error_result(
                        coordinator,
                        handler,
                        block.cid,
                        &block.doc_id,
                        &block.collection_id,
                        error,
                    )
                    .await,
                );
            }
        }
    }

    // A merged receiver may be the configured sender for a downstream hop.
    // Forward only to explicit replicators here, before the batch mark
    // discharges the upstream pending records; gossip rebroadcast remains
    // controlled by `rebroadcast_on_merge` below.
    let mut merged_cids = Vec::new();
    for (index, block) in merge_blocks.iter().enumerate() {
        let result_index = batch_result_start + index;
        let forward = match &results[result_index] {
            ReplicationResult::Merged { .. } => true,
            ReplicationResult::Skipped {
                terminal: true,
                reason,
                ..
            } => forward_owed(coordinator, &block.cid, reason).await,
            _ => continue,
        };
        if forward {
            if let Some(result) = forward_merged(
                coordinator,
                block.cid,
                block.block_data.as_ref(),
                &block.doc_id,
                &block.collection_id,
                &block.creator,
            )
            .await
            {
                results[result_index] = result;
                continue;
            }
        }
        merged_cids.push(block.cid);
    }

    // Batch mark_as_merged in one txn
    if !merged_cids.is_empty() {
        if let Err(e) = coordinator.mark_batch_as_merged(&merged_cids).await {
            tracing::error!(
                error = %e,
                count = merged_cids.len(),
                "Failed to batch mark_as_merged"
            );
            // Downgrade affected terminal results to MergedButNotMarked.
            for result in &mut results {
                let cid = match result {
                    ReplicationResult::Merged { cid, .. } => *cid,
                    ReplicationResult::Skipped {
                        cid,
                        terminal: true,
                        ..
                    } => *cid,
                    _ => continue,
                };

                if merged_cids.contains(&cid) {
                    *result = ReplicationResult::MergedButNotMarked {
                        cid,
                        error: e.to_string(),
                    };
                }
            }
        } else if crate::model_trace::ENABLED {
            for block in merge_blocks
                .iter()
                .filter(|block| merged_cids.contains(&block.cid))
            {
                crate::model_trace!(Merge {
                    doc: &block.doc_id,
                    head: block.cid.to_string(),
                });
            }
        }
    }

    if config.rebroadcast_on_merge {
        for (index, block) in merge_blocks.iter().enumerate() {
            let result_index = batch_result_start + index;
            if block.collection_id.is_empty()
                || !matches!(results[result_index], ReplicationResult::Merged { .. })
            {
                continue;
            }

            match coordinator
                .broadcast_local_update(
                    &block.cid,
                    block.block_data.as_ref(),
                    &block.doc_id,
                    &block.collection_id,
                )
                .await
            {
                Ok(
                    crate::sync::BroadcastResult::Success
                    | crate::sync::BroadcastResult::NoSubscribers,
                ) => {}
                Ok(crate::sync::BroadcastResult::PartialDocumentOnly {
                    collection_error_is_no_topic_peer: true,
                    ..
                }) => {}
                Ok(crate::sync::BroadcastResult::PartialDocumentOnly {
                    collection_error, ..
                }) => {
                    results[result_index] = ReplicationResult::MergedButBroadcastFailed {
                        cid: block.cid,
                        doc_id: block.doc_id.clone(),
                        collection_id: block.collection_id.clone(),
                        broadcast_error: format!(
                            "Partial: document topic succeeded but collection topic failed: {}",
                            collection_error
                        ),
                    };
                }
                Ok(crate::sync::BroadcastResult::PartialCollectionOnly {
                    document_error_is_no_topic_peer: true,
                    ..
                }) => {}
                Ok(crate::sync::BroadcastResult::PartialCollectionOnly {
                    document_error, ..
                }) => {
                    results[result_index] = ReplicationResult::MergedButBroadcastFailed {
                        cid: block.cid,
                        doc_id: block.doc_id.clone(),
                        collection_id: block.collection_id.clone(),
                        broadcast_error: format!(
                            "Partial: collection topic succeeded but document topic failed: {}",
                            document_error
                        ),
                    };
                }
                Err(error) => {
                    results[result_index] = ReplicationResult::MergedButBroadcastFailed {
                        cid: block.cid,
                        doc_id: block.doc_id.clone(),
                        collection_id: block.collection_id.clone(),
                        broadcast_error: error.to_string(),
                    };
                }
            }
        }
    }

    results
}

/// Process a sync event and return the result.
pub(super) async fn process_event<B, T, H>(
    coordinator: &SyncCoordinator<B, T>,
    event: SyncEvent,
    handler: &H,
    config: &ReplicationConfig,
) -> ReplicationResult
where
    B: Blockstore + 'static,
    T: P2PTransport,
    H: MergeHandler + ?Sized + 'static,
{
    match event {
        SyncEvent::BlockReceived {
            cid,
            doc_id,
            collection_id,
            creator,
            sender_peer,
            is_explicit_replicator,
            explicit_replay_authorization,
        } => {
            handle_block_received(
                coordinator,
                handler,
                config,
                cid,
                BlockMetadata::normal(
                    &doc_id,
                    &collection_id,
                    &creator,
                    sender_peer.as_deref(),
                    is_explicit_replicator,
                )
                .with_explicit_replay_authorization(explicit_replay_authorization),
            )
            .await
        }
        SyncEvent::SyncError { cid, error } => ReplicationResult::Failed { cid, error },
        SyncEvent::HeadsAlreadyMerged {
            cid,
            doc_id,
            collection_id,
        } => already_merged_result(cid, &doc_id, &collection_id),
        SyncEvent::GossipHeadDropped {
            root_cid,
            doc_id,
            collection_id,
            peer_id,
        } => ReplicationResult::GossipHeadDropped {
            cid: root_cid,
            doc_id,
            collection_id,
            peer_id,
        },
        SyncEvent::DagNeedsFetch {
            root_cid,
            missing,
            providers,
            doc_id,
            collection_id,
            creator,
            sender_peer,
            is_explicit_replicator,
            explicit_replay_authorization,
            peer_permit,
        } => {
            handle_dag_needs_fetch(
                coordinator,
                DagFetchRequest {
                    root_cid,
                    missing,
                    providers,
                    doc_id,
                    collection_id,
                    creator,
                    sender_peer,
                    is_explicit_replicator,
                    explicit_replay_authorization,
                    peer_permit,
                },
            )
            .await
        }
        SyncEvent::DagReady {
            root_cid,
            doc_id,
            collection_id,
            creator,
            sender_peer,
            is_explicit_replicator,
            explicit_replay_authorization,
        } => {
            // DAG is complete after block-sync fetch - process as block received
            tracing::info!(
                cid = %root_cid,
                doc_id = %doc_id,
                "DAG ready for merge after block-sync fetch"
            );
            handle_block_received(
                coordinator,
                handler,
                config,
                root_cid,
                BlockMetadata::normal(
                    &doc_id,
                    &collection_id,
                    &creator,
                    sender_peer.as_deref(),
                    is_explicit_replicator,
                )
                .with_explicit_replay_authorization(explicit_replay_authorization),
            )
            .await
        }
    }
}

/// The root of a dispatch that names no source peer and misses no block.
fn sourceless_complete_dispatch(event: &SyncEvent) -> Option<Cid> {
    match event {
        SyncEvent::DagNeedsFetch {
            root_cid,
            missing,
            sender_peer: None,
            ..
        } if missing.is_empty() => Some(*root_cid),
        _ => None,
    }
}

/// Whether the root block and every block it links are stored.
async fn dag_is_local<B>(blockstore: &B, root_cid: &Cid, diagnostics: &SyncDiagnostics) -> bool
where
    B: Blockstore,
{
    match blockstore.get(root_cid).await {
        Ok(Some(root_data)) => find_all_missing_links(blockstore, &root_data, diagnostics)
            .await
            .is_ok_and(|missing| missing.is_empty()),
        _ => false,
    }
}

fn into_dag_ready(event: SyncEvent) -> SyncEvent {
    match event {
        SyncEvent::DagNeedsFetch {
            root_cid,
            doc_id,
            collection_id,
            creator,
            sender_peer,
            is_explicit_replicator,
            explicit_replay_authorization,
            ..
        } => SyncEvent::DagReady {
            root_cid,
            doc_id,
            collection_id,
            creator,
            sender_peer,
            is_explicit_replicator,
            explicit_replay_authorization,
        },
        other => other,
    }
}

/// Process one sync event, unless the block it would merge already merged.
///
/// It takes no merge lock and waits for no other merge or fetch of the CID: one
/// merge per CID comes from the exactly-once race on the block's applied key
/// (`h/p/`) in the merge transaction, which a concurrent merge of the same
/// block loses or finds already applied.
pub(super) async fn process_one_event<B, T, H>(
    coordinator: &SyncCoordinator<B, T>,
    event: SyncEvent,
    handler: &H,
    config: &ReplicationConfig,
) -> ReplicationResult
where
    B: Blockstore + 'static,
    T: P2PTransport,
    H: MergeHandler + ?Sized + 'static,
{
    // Own the queued slot before reconciliation can return without merging.
    // A dispatch without a source peer goes to transport block sync, which
    // asks for the whole DAG when nothing is missing: a complete root merges
    // here instead.
    let (event, _pending_owner) = match sourceless_complete_dispatch(&event) {
        Some(root_cid) => {
            let owner = coordinator.pending_dag_merge_guard(root_cid);
            if dag_is_local(
                coordinator.blockstore().as_ref(),
                &root_cid,
                &coordinator.manager().diagnostics(),
            )
            .await
            {
                (into_dag_ready(event), owner)
            } else {
                (event, None)
            }
        }
        None => {
            let owner =
                event_merge_cid(&event).and_then(|cid| coordinator.pending_dag_merge_guard(cid));
            (event, owner)
        }
    };
    if let Some(cid) = event_merge_cid(&event) {
        if let Some(result) = skipped_if_already_merged(coordinator, &event, cid).await {
            return result;
        }
    }
    process_event(coordinator, event, handler, config).await
}

pub(super) async fn process_events_individually<B, T, H>(
    coordinator: &SyncCoordinator<B, T>,
    events: Vec<SyncEvent>,
    handler: &H,
    config: &ReplicationConfig,
) -> Vec<ReplicationResult>
where
    B: Blockstore + 'static,
    T: P2PTransport,
    H: MergeHandler + ?Sized + 'static,
{
    let mut results = Vec::with_capacity(events.len());
    for event in events {
        results.push(process_one_event(coordinator, event, handler, config).await);
    }
    results
}

pub(super) fn has_duplicate_merge_cids(events: &[SyncEvent]) -> bool {
    let mut seen = rapidhash::RapidHashSet::with_capacity(events.len());
    events
        .iter()
        .filter_map(event_merge_cid)
        .any(|cid| !seen.insert(cid))
}
