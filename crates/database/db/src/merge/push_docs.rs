use rapidhash::{HashMapExt, HashSetExt, RapidHashMap, RapidHashSet};
use std::sync::Arc;

use acp::DocumentACP;
use bytes::Bytes;
use p2p::access::SendDecision;
use p2p::message::PushLogRequest;
use p2p::transport::PeerId;
use p2p::P2PTransport;
use storage::corekv::{Reader, Store};
use storage::stores::peerstore::ReplayMarkerWrite;

mod follow;
mod landing;
mod selected;
mod selection;
mod stop;

pub use follow::FollowError;
pub use stop::{SelectedPushStop, StopOnDrop};

use crate::database::DB;
use crate::merge::push_docs_common::load_latest_composite_head_cids;
use crate::merge::push_docs_creator::resolve_push_creator;
use crate::merge::push_docs_replay::{
    persist_owned_replay_failures, OwnedReplayDocumentFailure, ReplayPushConfig, ReplayPushGate,
    ReplayPushSendError,
};

enum PushOwnership {
    Replicator(u64),
    Selected(RapidHashSet<(String, String)>),
}

#[derive(Debug, Clone, Copy, Default)]
pub struct PushExistingDocsSeOptions<'a> {
    pub encryption_key: Option<&'a [u8]>,
    pub identity_pubkey: Option<&'a [u8]>,
}

/// Index an optional `(collection_name, doc_id)` allowlist.
///
/// `None` means every document in the scanned collections should be considered.
fn allowlist_index(
    allowlist: Option<&[(String, String)]>,
) -> Option<RapidHashMap<&str, RapidHashSet<&str>>> {
    let docs = allowlist?;
    let mut index: RapidHashMap<&str, RapidHashSet<&str>> = RapidHashMap::new();
    for (collection, doc_id) in docs {
        index
            .entry(collection.as_str())
            .or_default()
            .insert(doc_id.as_str());
    }
    Some(index)
}

fn unique_collection_names(docs: &[(String, String)]) -> Vec<String> {
    let mut names = Vec::new();
    let mut seen = RapidHashSet::new();
    for (collection, _) in docs {
        if seen.insert(collection.as_str()) {
            names.push(collection.clone());
        }
    }
    names
}

fn document_is_allowlisted(
    collection_name: &str,
    doc_id: &str,
    allowlist: Option<&RapidHashMap<&str, RapidHashSet<&str>>>,
) -> bool {
    match allowlist {
        None => true,
        Some(index) => index
            .get(collection_name)
            .is_some_and(|ids| ids.contains(doc_id)),
    }
}

/// Push existing documents to a replicator peer through the configured transport.
#[allow(clippy::too_many_arguments)]
pub async fn push_existing_docs<S, T>(
    transport: &T,
    db: &DB<S>,
    document_acp: Option<&dyn DocumentACP>,
    peer_id: &PeerId,
    collections: &[String],
    replicator: &p2p::ReplicatorInfo,
    se_options: PushExistingDocsSeOptions<'_>,
    matcher: &dyn p2p::replicator::ReplicationFilterMatcher,
    car_authority: &p2p::sync::HeadHintCarAuthority,
) -> crate::Result<()>
where
    S: Store + 'static,
    T: P2PTransport,
{
    push_existing_docs_with_config(
        transport,
        db,
        document_acp,
        peer_id,
        collections,
        replicator,
        se_options,
        ReplayPushConfig::default(),
        matcher,
        car_authority,
    )
    .await
}

/// Push an explicit `(collection_name, doc_id)` set without adding a subscription.
///
/// Every call sends every selected document's current heads and succeeds only
/// when the peer acknowledged all of them, unchanged, in this call, independently
/// of continuous replication to the same peer. Acknowledgements are recorded as
/// they arrive; an earlier call's never lets a document be skipped. Subscription
/// filters, retry markers and retry deadlines neither apply nor change.
///
/// Each selected head gets one `send_timeout` deadline starting at its first
/// actual send after initial pacing. Receiver pauses and retries spend that same
/// deadline; a fresh ACK advances to the next head with a new deadline.
/// Pacing, slot counts and the per-send deadline come from `replay_config`. The
/// first send deadline, lost connection or expired current-head deadline raises `stop`, as
/// does dropping this future or the caller raising it: no further document
/// starts and no started task sends again. Sends already on the wire end on
/// their own deadline and are joined, and what they acknowledge is kept. A
/// stopped or partial call returns an error naming its cause and the
/// unacknowledged documents.
#[allow(clippy::too_many_arguments)]
pub async fn push_existing_docs_by_id<S, T>(
    transport: &T,
    db: &DB<S>,
    document_acp: Option<&dyn DocumentACP>,
    peer_id: &PeerId,
    docs: &[(String, String)],
    se_options: PushExistingDocsSeOptions<'_>,
    replay_config: ReplayPushConfig,
    matcher: &dyn p2p::replicator::ReplicationFilterMatcher,
    car_authority: &p2p::sync::HeadHintCarAuthority,
    stop: &SelectedPushStop,
) -> crate::Result<()>
where
    S: Store + 'static,
    T: P2PTransport,
{
    let collections = unique_collection_names(docs);
    Ok(push_existing_docs_with_config_and_allowlist(
        transport,
        db,
        document_acp,
        peer_id,
        &collections,
        None,
        se_options,
        replay_config,
        matcher,
        car_authority,
        Some(docs),
        stop,
    )
    .await?)
}

/// Push existing documents with explicit replay limits.
#[allow(clippy::too_many_arguments)]
pub async fn push_existing_docs_with_config<S, T>(
    transport: &T,
    db: &DB<S>,
    document_acp: Option<&dyn DocumentACP>,
    peer_id: &PeerId,
    collections: &[String],
    replicator: &p2p::ReplicatorInfo,
    se_options: PushExistingDocsSeOptions<'_>,
    replay_config: ReplayPushConfig,
    matcher: &dyn p2p::replicator::ReplicationFilterMatcher,
    car_authority: &p2p::sync::HeadHintCarAuthority,
) -> crate::Result<()>
where
    S: Store + 'static,
    T: P2PTransport,
{
    Ok(push_existing_docs_with_config_and_allowlist(
        transport,
        db,
        document_acp,
        peer_id,
        collections,
        Some(replicator),
        se_options,
        replay_config,
        matcher,
        car_authority,
        None,
        &SelectedPushStop::new(),
    )
    .await?)
}

/// Push existing documents, optionally restricted to an allowlist of
/// `(collection_name, doc_id)` pairs. `None` scans every document in
/// `collections`. Only an allowlisted (selected) call raises or reads `stop`.
#[allow(clippy::too_many_arguments)]
async fn push_existing_docs_with_config_and_allowlist<S, T>(
    transport: &T,
    db: &DB<S>,
    document_acp: Option<&dyn DocumentACP>,
    peer_id: &PeerId,
    collections: &[String],
    replicator: Option<&p2p::ReplicatorInfo>,
    se_options: PushExistingDocsSeOptions<'_>,
    replay_config: ReplayPushConfig,
    matcher: &dyn p2p::replicator::ReplicationFilterMatcher,
    car_authority: &p2p::sync::HeadHintCarAuthority,
    allowlist: Option<&[(String, String)]>,
    stop: &SelectedPushStop,
) -> Result<(), String>
where
    S: Store + 'static,
    T: P2PTransport,
{
    // Dropped unfinished, this call's started tasks see the stop at their next
    // block instead of sending the rest of an abandoned selection. A call that
    // returns has joined every task it started.
    let stop_on_drop = allowlist.is_some().then(|| stop.stop_on_drop());
    let result = push_existing_docs_owned(
        transport,
        db,
        document_acp,
        peer_id,
        collections,
        replicator,
        se_options,
        replay_config,
        matcher,
        car_authority,
        allowlist,
        stop,
    )
    .await;
    if let Some(guard) = stop_on_drop {
        guard.disarm();
    }
    result
}

/// Why a document was not pushed to a peer whose identity is not known.
const UNPROVED: &str = "not sent: the peer did not prove its identity";

#[allow(clippy::too_many_arguments)]
async fn push_existing_docs_owned<S, T>(
    transport: &T,
    db: &DB<S>,
    document_acp: Option<&dyn DocumentACP>,
    peer_id: &PeerId,
    collections: &[String],
    replicator: Option<&p2p::ReplicatorInfo>,
    se_options: PushExistingDocsSeOptions<'_>,
    replay_config: ReplayPushConfig,
    matcher: &dyn p2p::replicator::ReplicationFilterMatcher,
    car_authority: &p2p::sync::HeadHintCarAuthority,
    allowlist: Option<&[(String, String)]>,
    stop: &SelectedPushStop,
) -> Result<(), String>
where
    S: Store + 'static,
    T: P2PTransport,
{
    let selected = allowlist.is_some();
    let mut send_check = super::push_docs_share::SendCheck::new(db, peer_id);
    let network = db.network().map_err(|error| error.to_string())?;
    super::push_docs_network::wait_for_peer(&network, transport, peer_id, stop).await?;

    let local_peer_id = transport.local_peer_id().to_string();
    let peerstore = db
        .peerstore()
        .with_retry_schedule(replay_config.retry_schedule.clone());
    let mut ownership = if let Some(docs) = allowlist {
        PushOwnership::Selected(docs.iter().cloned().collect())
    } else {
        let current = peerstore
            .get_replicator_incarnation(peer_id.as_str())
            .await
            .map_err(|error| format!("failed to load replicator: {error}"))?
            .ok_or_else(|| {
                format!("replicator {peer_id} removed before existing-document replay")
            })?;
        let incarnation = replay_config.install_incarnation.unwrap_or(current);
        if incarnation != current {
            return Err(format!(
                "replicator {peer_id} changed before existing-document replay"
            ));
        }
        PushOwnership::Replicator(incarnation)
    };
    let txn = db
        .new_txn(true)
        .await
        .map_err(|e| format!("failed to create transaction: {}", e))?;

    let datastore = txn
        .datastore()
        .map_err(|e| format!("failed to get datastore: {}", e))?;
    let systemstore = txn
        .systemstore()
        .map_err(|e| format!("failed to get systemstore: {}", e))?;

    car_authority.bind_peerstore(db.peerstore());
    let selected_count = match &ownership {
        PushOwnership::Selected(pending) => pending.len(),
        PushOwnership::Replicator(_) => 0,
    };
    let mut failures: RapidHashMap<(String, String), String> = RapidHashMap::new();
    let mut owned_replay_failures = Vec::new();
    let mut push_handles = Vec::new();
    let head_timeout = replay_config.send_timeout;
    let replay_gate = Arc::new(ReplayPushGate::new(replay_config, network.clone()));
    let allowlist_by_collection = allowlist_index(allowlist);

    let mut replica_filter = replicator.map(|replicator| {
        follow::ReplicaFilter::new(&datastore, &systemstore, matcher, replicator)
    });
    // A chunk goes to a filtered peer only after its parent, so parents are queued first.
    let mut queued_parents: RapidHashMap<String, Arc<landing::ParentLanding>> = RapidHashMap::new();
    let mut ordered: Vec<&String> = collections.iter().collect();
    ordered.sort_by_key(|name| {
        db.get_collection(name)
            .ok()
            .flatten()
            .is_some_and(|collection| collection.schema().chunk_of.is_some())
    });
    let preparation: Result<(), String> = async {
        'collections: for col_name in ordered {
            if let Some(ref allowed) = allowlist_by_collection {
                if !allowed.contains_key(col_name.as_str()) {
                    continue;
                }
            }

            let collection = match db
                .get_collection(col_name)
                .map_err(|e| format!("failed to get collection: {}", e))?
            {
                Some(c) => c,
                None => {
                    if let Some(allowed) = &allowlist_by_collection {
                        for doc in allowed.get(col_name.as_str()).into_iter().flatten() {
                            failures.insert(
                                (col_name.clone(), (*doc).to_owned()),
                                "collection not found".into(),
                            );
                        }
                    }
                    continue;
                }
            };

            let doc_ids = selection::document_ids(
                &collection,
                &datastore,
                &systemstore,
                allowlist_by_collection.as_ref().and_then(|ids| ids.get(col_name.as_str())),
            )
            .await?;
            let deciding = follow::Deciding::of(db, &collection).map_err(|e| e.to_string())?;
            // Only a filtered parent's chunks wait for it.
            let tracks_parents = !collection.schema().chunked_fields.is_empty()
                && replicator.is_some_and(|replicator| {
                    replicator.is_filtered_for_collection(collection.collection_id())
                });

            'documents: for (doc_short_id, doc_id) in &doc_ids {
                if selected && stop.is_stopped() {
                    break 'collections;
                }
                if !document_is_allowlisted(col_name, doc_id, allowlist_by_collection.as_ref()) {
                    continue;
                }

                let mut waits_for = None;
                if let Some(filter) = replica_filter.as_mut() {
                    match filter
                        .decide(&collection, &deciding, *doc_short_id)
                        .await
                        .map_err(|e| e.to_string())?
                    {
                        follow::Decision::Take => {}
                        follow::Decision::Refuse => continue,
                        follow::Decision::TakeWithParent(parent) => {
                            let landing = queued_parents.get(&parent.doc_id).cloned();
                            waits_for = Some((parent.doc_id, landing));
                        }
                    }
                }

                let permit = replay_gate
                    .acquire_document_task()
                    .await
                    .map_err(|e| format!("replay gate closed before scheduling push: {e}"))?;
                // A task raises the stop before releasing its slot, so a
                // slot freed by a failure never starts another document.
                if selected && stop.is_stopped() {
                    break 'collections;
                }

                // Tracked replay registers before the fallible serving capability,
                // the head read and the block read, so a refused grant or signature
                // leaves its durable retry owner intact and a live write that lands
                // first is included in the snapshot this replay sends.
                // The marker belongs to this replay's install: once the peer is
                // removed or rewritten (a removed collection takes a new
                // incarnation), the replay writes nothing more and stops. A
                // document a live push already holds with a newer marker is
                // owed by that marker, so the replay leaves it to it.
                let marker_generation = if let PushOwnership::Replicator(incarnation) = &ownership {
                    match peerstore
                        .observe_push_head_for_incarnation(
                            peer_id.as_str(),
                            doc_id,
                            collection.collection_id(),
                            *incarnation,
                        )
                        .await
                        .map_err(|error| format!("failed to register replay marker: {error}"))?
                    {
                        ReplayMarkerWrite::Written(generation) => Some(generation),
                        ReplayMarkerWrite::Superseded => continue 'documents,
                        ReplayMarkerWrite::InstallReplaced => {
                            return Err(format!(
                                "replicator {peer_id} removed or reconfigured during existing-document replay"
                            ));
                        }
                    }
                } else {
                    None
                };

                // A peer that may not be sent the document under its policy
                // is pushed nothing of it and owed nothing: a change in this
                // node's log that gives it share offers the document again.
                // One that did not prove its identity stays owed.
                match send_check.allows(collection.collection_id(), doc_id).await {
                    SendDecision::Send => {}
                    SendDecision::NotShared => {
                        if selected {
                            failures.insert(
                                (col_name.clone(), doc_id.clone()),
                                format!(
                                    "document {doc_id} is not served to {peer_id}: it does not hold share on it here"
                                ),
                            );
                        }
                        if let Some(marker_generation) = marker_generation {
                            if let Err(error) = peerstore
                                .complete_retry_scope(
                                    peer_id.as_str(),
                                    doc_id,
                                    collection.collection_id(),
                                    false,
                                    marker_generation,
                                    &[],
                                )
                                .await
                            {
                                failures.insert(
                                    (col_name.clone(), doc_id.clone()),
                                    format!("failed to clear an unshared retry marker: {error}"),
                                );
                                owned_replay_failures.push(OwnedReplayDocumentFailure {
                                    doc_id: doc_id.clone(),
                                    collection_id: collection.collection_id().to_string(),
                                    marker_generation,
                                });
                            }
                        }
                        continue 'documents;
                    }
                    SendDecision::Undecided => {
                        failures.insert(
                            (col_name.clone(), doc_id.clone()),
                            UNPROVED.to_owned(),
                        );
                        if let Some(marker_generation) = marker_generation {
                            owned_replay_failures.push(OwnedReplayDocumentFailure {
                                doc_id: doc_id.clone(),
                                collection_id: collection.collection_id().to_string(),
                                marker_generation,
                            });
                        }
                        continue 'documents;
                    }
                }

                let waits_for = match waits_for {
                    Some((parent_id, Some(landing))) => Some((parent_id, landing)),
                    Some((parent_id, None)) => {
                        // The chunk's durable retry sends it after its parent.
                        failures.insert(
                            (col_name.clone(), doc_id.clone()),
                            format!("filtered replay parent {parent_id} was not queued"),
                        );
                        if let Some(marker_generation) = marker_generation {
                            owned_replay_failures.push(OwnedReplayDocumentFailure {
                                doc_id: doc_id.clone(),
                                collection_id: collection.collection_id().to_string(),
                                marker_generation,
                            });
                        }
                        continue 'documents;
                    }
                    None => None,
                };

                let doc_txn = match db.new_txn(true).await {
                    Ok(txn) => txn,
                    Err(error) => {
                        failures.insert(
                            (col_name.clone(), doc_id.clone()),
                            format!("failed to read replay document: {error}"),
                        );
                        if let Some(marker_generation) = marker_generation {
                            owned_replay_failures.push(OwnedReplayDocumentFailure {
                                doc_id: doc_id.clone(),
                                collection_id: collection.collection_id().to_string(),
                                marker_generation,
                            });
                        }
                        continue 'documents;
                    }
                };
                let doc_datastore = doc_txn
                    .datastore()
                    .map_err(|error| format!("failed to get replay datastore: {error}"))?;
                let doc_systemstore = doc_txn
                    .systemstore()
                    .map_err(|error| format!("failed to get replay systemstore: {error}"))?;
                // The filter decides again at the snapshot the heads are read
                // from, so a document that stopped matching is not sent. A
                // chunk keeps its parent's decision, made once per replay.
                if let (Some(replicator), None) = (replicator, &deciding.parent) {
                    let decision =
                        follow::ReplicaFilter::new(&doc_datastore, &doc_systemstore, matcher, replicator)
                            .decide(&collection, &deciding, *doc_short_id)
                            .await
                            .map_err(|error| error.to_string());
                    match decision {
                        Ok(follow::Decision::Take | follow::Decision::TakeWithParent(_)) => {}
                        Ok(follow::Decision::Refuse) => {
                            drop(doc_systemstore);
                            drop(doc_datastore);
                            drop(doc_txn);
                            let Some(marker_generation) = marker_generation else {
                                continue 'documents;
                            };
                            // A marker that cannot be cleared stays with the
                            // retry sweep, which applies the filter again; the
                            // replay goes on with the rest.
                            if let Err(error) = peerstore
                                .complete_retry_scope(
                                    peer_id.as_str(),
                                    doc_id,
                                    collection.collection_id(),
                                    false,
                                    marker_generation,
                                    &[],
                                )
                                .await
                            {
                                failures.insert(
                                    (col_name.clone(), doc_id.clone()),
                                    format!("failed to clear filtered retry marker: {error}"),
                                );
                                owned_replay_failures.push(OwnedReplayDocumentFailure {
                                    doc_id: doc_id.clone(),
                                    collection_id: collection.collection_id().to_string(),
                                    marker_generation,
                                });
                            }
                            continue 'documents;
                        }
                        Err(error) => {
                            failures.insert((col_name.clone(), doc_id.clone()), error);
                            if let Some(marker_generation) = marker_generation {
                                owned_replay_failures.push(OwnedReplayDocumentFailure {
                                    doc_id: doc_id.clone(),
                                    collection_id: collection.collection_id().to_string(),
                                    marker_generation,
                                });
                            }
                            continue 'documents;
                        }
                    }
                }
                let headstore = doc_txn
                    .headstore()
                    .map_err(|error| format!("failed to get headstore: {error}"))?;
                let blockstore_view = doc_txn
                    .blockstore()
                    .map_err(|error| format!("failed to get blockstore: {error}"))?;
                let mut doc_blocks = Vec::new();
                for head_cid in
                    load_latest_composite_head_cids(&headstore, &blockstore_view, *doc_short_id).await
                {
                    let block_data = match blockstore_view.get(&head_cid.to_bytes()).await {
                        Ok(Some(data)) => data,
                        _ => continue,
                    };
                    doc_blocks.push((head_cid, block_data));
                }
                drop(blockstore_view);
                drop(headstore);
                drop(doc_systemstore);
                drop(doc_datastore);
                drop(doc_txn);

                let mut replay_head_cids: Vec<_> = doc_blocks.iter().map(|(cid, _)| *cid).collect();
                replay_head_cids.sort_unstable();

                if doc_blocks.is_empty() {
                    failures.insert(
                        (col_name.clone(), doc_id.clone()),
                        "no readable composite heads".into(),
                    );
                    if let Some(marker_generation) = marker_generation {
                        owned_replay_failures.push(OwnedReplayDocumentFailure {
                            doc_id: doc_id.clone(),
                            collection_id: collection.collection_id().to_string(),
                            marker_generation,
                        });
                    }
                    continue;
                }

                let creator =
                    resolve_push_creator(document_acp, &collection, doc_id, &local_peer_id).await;
                let mut requests = Vec::new();
                for (block_cid, block_data) in doc_blocks {
                    let grant = if selected {
                        peerstore
                            .grant_selected_car_root(peer_id.as_str(), &block_cid.to_bytes())
                            .await
                            .map_err(|error| format!(
                                "selected document {col_name}/{doc_id}: failed to persist CAR authority: {error}"
                            ))?;
                        None
                    } else {
                        let Some(grant) = car_authority.register(peer_id.clone(), block_cid) else {
                            tracing::warn!(%peer_id, %doc_id, %block_cid, "Selective CAR authority full");
                            failures.insert(
                                (col_name.clone(), doc_id.clone()),
                                "CAR authority capacity reached".into(),
                            );
                            if let Some(marker_generation) = marker_generation {
                                owned_replay_failures.push(OwnedReplayDocumentFailure {
                                    doc_id: doc_id.clone(),
                                    collection_id: collection.collection_id().to_string(),
                                    marker_generation,
                                });
                            }
                            continue 'documents;
                        };
                        Some(grant)
                    };
                    let mut request = PushLogRequest::new(
                        doc_id.clone(),
                        Bytes::from(block_cid.to_bytes()),
                        collection.collection_id().to_string(),
                        creator.clone(),
                        block_data,
                    );
                    if let Err(e) = p2p::signing::sign_with_transport(transport, &mut request) {
                        failures.insert(
                            (col_name.clone(), doc_id.clone()),
                            format!("failed to sign head {block_cid}: {e}"),
                        );
                        if let Some(marker_generation) = marker_generation {
                            owned_replay_failures.push(OwnedReplayDocumentFailure {
                                doc_id: doc_id.clone(),
                                collection_id: collection.collection_id().to_string(),
                                marker_generation,
                            });
                        }
                        tracing::warn!(error = %e, "Failed to sign PushLog request");
                        continue 'documents;
                    }
                    requests.push((grant, request));
                }

                if !requests.is_empty() {
                    let landing =
                        tracks_parents.then(|| Arc::new(landing::ParentLanding::default()));
                    let t = transport.clone();
                    let pid = peer_id.clone();
                    let gate = replay_gate.clone();
                    let peer_key = pid.clone();
                    let retry_store = db.peerstore();
                    let replay_doc_id = doc_id.clone();
                    let replay_collection_id = collection.collection_id().to_string();
                    let total_blocks = requests.len();
                    let task_stop = stop.clone();
                    let replies = car_authority.clone();
                    let head_network = network.clone();
                    let landing_guard = landing::LandingGuard::new(landing.clone());
                    if let Some(landing) = landing {
                        queued_parents.insert(doc_id.clone(), landing);
                    }
                    push_handles.push((
                        col_name.clone(),
                        replay_doc_id,
                        replay_collection_id,
                        *doc_short_id,
                        replay_head_cids,
                        marker_generation,
                        network.run(async move {
                            let _permit = permit;
                            if let Some((parent_id, parent)) = waits_for {
                                // A chunk the peer would hold without its parent waits for its retry, which sends both.
                                if !parent.landed().await {
                                    return Err(format!("parent {parent_id} of the chunk was not delivered"));
                                }
                            }
                            let mut completed_blocks = 0usize;
                            for (_car_grant, req) in requests {
                                if selected && task_stop.is_stopped() {
                                    return Err(ReplayPushSendError::Stopped.to_string());
                                }
                                let cid = req.cid.clone();
                                let sent = if selected {
                                    let deadline = selected::HeadDeadline::new(head_timeout, head_network.clone());
                                    selected::send(
                                        &t, &gate, &deadline, &task_stop, &peer_key, &req,
                                    ).await
                                } else {
                                    gate.send_pushlog_with_admission_merge(
                                        &peer_key,
                                        super::push_docs_replay::check_retry_admission_merge(&retry_store, &pid),
                                        t.send_two_stream_request(&pid, req),
                                    ).await
                                };
                                match sent {
                                    Ok(reply) if reply.err_message.is_some() => {
                                        replies.record_reply(&reply);
                                        if !selected {
                                            if let Err(error) = super::push_docs_replay::persist_retry_after(
                                                &retry_store, &pid, &reply,
                                            ).await {
                                                tracing::warn!(%error, "Failed to persist replay admission deadline");
                                            }
                                        }
                                        tracing::warn!(
                                            peer_id = %pid,
                                            completed_blocks,
                                            total_blocks,
                                            cid_len = cid.len(),
                                            error = %reply.err_message.as_deref().unwrap_or("unknown pushlog error"),
                                            "Existing document PushLog was rejected"
                                        );
                                        return Err(format!(
                                            "peer rejected head: {}; retry_after_ms={:?}",
                                            reply.err_message.as_deref().unwrap_or("unknown error"),
                                            reply.retry_after_ms,
                                        ));
                                    }
                                    Ok(_) => {
                                        completed_blocks += 1;
                                    }
                                    Err(e) => {
                                        if selected && stop::stops_selected_transfer(&e) {
                                            task_stop.stop(e.to_string());
                                        }
                                        if e.is_connection_like() {
                                            tracing::debug!(
                                                peer_id = %pid,
                                                completed_blocks,
                                                total_blocks,
                                                cid_len = cid.len(),
                                                error = %e,
                                                "Existing document replay stopped because the connection became unavailable"
                                            );
                                        } else {
                                            tracing::warn!(
                                                peer_id = %pid,
                                                completed_blocks,
                                                total_blocks,
                                                cid_len = cid.len(),
                                                error = %e,
                                                "Existing document PushLog failed"
                                            );
                                        }
                                        return Err(e.to_string());
                                    }
                                }
                            }
                            landing_guard.landed();
                            Ok(())
                        }),
                    ));
                }
            }
        }

        Ok(())
    }
    .await;

    if let Some(filter) = replica_filter
        .as_ref()
        .filter(|filter| filter.without_parent > 0)
    {
        tracing::info!(
            peer = %peer_id,
            chunks = filter.without_parent,
            "filtered replicator: chunks whose parent is not on this node were not replayed"
        );
    }

    tracing::debug!(task_count = push_handles.len(), "awaiting push tasks");
    let mut completion_error = None;
    for (
        collection_name,
        doc_id,
        collection_id,
        doc_short_id,
        attempted_heads,
        marker_generation,
        jh,
    ) in push_handles
    {
        match jh.await {
            Some(Ok(())) => {
                let acknowledged: Result<bool, String> = async {
                    let verify_txn = db.new_txn(true).await.map_err(|error| {
                        format!("replay head verification transaction: {error}")
                    })?;
                    let verify_heads = verify_txn.headstore().map_err(|error| error.to_string())?;
                    let verify_blocks =
                        verify_txn.blockstore().map_err(|error| error.to_string())?;
                    let mut current_heads = load_latest_composite_head_cids(
                        &verify_heads,
                        &verify_blocks,
                        doc_short_id,
                    )
                    .await;
                    current_heads.sort_unstable();
                    if current_heads != attempted_heads {
                        return Ok(false);
                    }
                    let acknowledged_heads = current_heads
                        .iter()
                        .map(ToString::to_string)
                        .collect::<Vec<_>>();
                    if let Some(marker_generation) = marker_generation {
                        peerstore
                            .complete_retry_scope(
                                peer_id.as_str(),
                                &doc_id,
                                &collection_id,
                                false,
                                marker_generation,
                                &acknowledged_heads,
                            )
                            .await
                            .map_err(|error| format!("failed to clear replay marker: {error}"))?;
                    } else {
                        peerstore
                            .record_acknowledged_heads(
                                peer_id.as_str(),
                                &doc_id,
                                &collection_id,
                                false,
                                &acknowledged_heads,
                            )
                            .await
                            .map_err(|error| format!("failed to record selected heads: {error}"))?;
                    }
                    Ok(true)
                }
                .await;
                match acknowledged {
                    Ok(true) => {
                        if let PushOwnership::Selected(pending) = &mut ownership {
                            pending.remove(&(collection_name, doc_id));
                        }
                    }
                    Ok(false) => {
                        failures.insert(
                            (collection_name, doc_id.clone()),
                            "document heads changed during transfer".into(),
                        );
                        if let Some(marker_generation) = marker_generation {
                            owned_replay_failures.push(OwnedReplayDocumentFailure {
                                doc_id,
                                collection_id,
                                marker_generation,
                            });
                        }
                    }
                    Err(error) => {
                        completion_error.get_or_insert_with(|| {
                            format!("document {collection_name}/{doc_id}: {error}")
                        });
                        failures.insert((collection_name, doc_id.clone()), error);
                        if let Some(marker_generation) = marker_generation {
                            owned_replay_failures.push(OwnedReplayDocumentFailure {
                                doc_id,
                                collection_id,
                                marker_generation,
                            });
                        }
                    }
                }
            }
            Some(Err(error)) => {
                failures.insert((collection_name, doc_id.clone()), error);
                if let Some(marker_generation) = marker_generation {
                    owned_replay_failures.push(OwnedReplayDocumentFailure {
                        doc_id,
                        collection_id,
                        marker_generation,
                    });
                }
            }
            None => {
                failures.insert(
                    (collection_name, doc_id.clone()),
                    "push task panicked or was cancelled".into(),
                );
                tracing::error!(%doc_id, "Replay push task panicked or was cancelled");
                if let Some(marker_generation) = marker_generation {
                    owned_replay_failures.push(OwnedReplayDocumentFailure {
                        doc_id,
                        collection_id,
                        marker_generation,
                    });
                }
            }
        }
    }
    tracing::debug!("all push tasks completed");
    match &ownership {
        PushOwnership::Replicator(incarnation) => {
            persist_owned_replay_failures(
                &peerstore,
                peer_id,
                *incarnation,
                &owned_replay_failures,
            )
            .await
            .map_err(|error| error.to_string())?;
        }
        PushOwnership::Selected(pending) if !pending.is_empty() => {
            let mut reasons: Vec<_> = pending
                .iter()
                .map(|scope| {
                    let reason = failures.get(scope).map(String::as_str).unwrap_or(
                        if preparation.is_err() {
                            "not sent because preparation failed"
                        } else if stop.is_stopped() {
                            "not sent because the push stopped"
                        } else {
                            "document not found in collection"
                        },
                    );
                    format!("{}/{}: {reason}", scope.0, scope.1)
                })
                .collect();
            reasons.sort_unstable();
            if let Some(cause) = stop.cause() {
                reasons.insert(0, format!("stopped: {cause}"));
            }
            if let Err(error) = preparation {
                reasons.push(error);
            }
            return Err(format!(
                "selected document push incomplete ({} of {} acknowledged): {}",
                selected_count - pending.len(),
                selected_count,
                reasons.join("; ")
            ));
        }
        PushOwnership::Selected(_) => {}
    }

    preparation?;
    if let Some(error) = completion_error {
        return Err(error);
    }

    if let Some(se_key) = se_options.encryption_key {
        let coordinator = match se_options.identity_pubkey {
            Some(pubkey) => crate::merge::se::SECoordinator::with_key_and_identity(
                se_key.to_vec(),
                pubkey.to_vec(),
            ),
            None => crate::merge::se::SECoordinator::with_key(se_key.to_vec()),
        };

        for col_name in collections {
            if let Some(ref allowed) = allowlist_by_collection {
                if !allowed.contains_key(col_name.as_str()) {
                    continue;
                }
            }

            let collection = match db.get_collection(col_name) {
                Ok(Some(c)) => c,
                _ => continue,
            };

            let encrypted_indexes = &collection.schema().encrypted_indexes;
            if encrypted_indexes.is_empty() {
                continue;
            }

            tracing::debug!(collection = %col_name, index_count = encrypted_indexes.len(), "generating SE artifacts");

            let deciding = follow::Deciding::of(db, &collection).map_err(|e| format!("SE: {e}"))?;
            let se_doc_ids = selection::document_ids(
                &collection,
                &datastore,
                &systemstore,
                allowlist_by_collection
                    .as_ref()
                    .and_then(|ids| ids.get(col_name.as_str())),
            )
            .await
            .map_err(|error| format!("SE: {error}"))?;

            let mut all_artifacts = Vec::new();
            for (doc_short_id, doc_id) in &se_doc_ids {
                if !document_is_allowlisted(col_name, doc_id, allowlist_by_collection.as_ref()) {
                    continue;
                }

                if let Some(filter) = replica_filter.as_mut() {
                    let decision = filter
                        .decide(&collection, &deciding, *doc_short_id)
                        .await
                        .map_err(|e| format!("SE: {e}"))?;
                    if decision != follow::Decision::Take {
                        continue;
                    }
                }

                let doc_key = storage::keys::doc_key(collection.collection_id(), *doc_short_id);
                let doc_data = match datastore.get(&doc_key).await {
                    Ok(Some(data)) => data,
                    _ => continue,
                };

                let doc = match crdt::stored::document_from_storage(
                    &doc_data,
                    collection.schema_arc(),
                    collection.crdts(),
                ) {
                    Ok(d) => d,
                    Err(e) => {
                        tracing::warn!(doc_id = %doc_id, error = %e, "SE: failed to deserialize document");
                        continue;
                    }
                };

                let field_values: rapidhash::RapidHashMap<String, document::NormalValue> = doc
                    .values()
                    .iter()
                    .map(|(k, v)| (k.clone(), v.value().clone()))
                    .collect();

                match coordinator.generate_artifacts_se(
                    collection.collection_id(),
                    doc_id,
                    encrypted_indexes,
                    &[],
                    &field_values,
                ) {
                    Ok(artifacts) => {
                        for a in artifacts {
                            all_artifacts.push(p2p::message::SEArtifact::new(
                                &a.doc_id,
                                &a.index_id,
                                a.search_tag,
                            ));
                        }
                    }
                    Err(e) => {
                        tracing::warn!(doc_id = %doc_id, error = %e, "SE: failed to generate artifacts");
                    }
                }
            }

            if !all_artifacts.is_empty() {
                tracing::debug!(artifact_count = all_artifacts.len(), collection = %col_name, peer_id = %peer_id, "sending SE artifacts");

                let se_request = p2p::message::PushSEArtifactsRequest::new(
                    collection.collection_id().to_string(),
                    all_artifacts,
                );

                let sent = super::push_docs_network::send_se_artifacts(
                    &network, transport, peer_id, se_request,
                )
                .await;
                if let Err(e) = sent {
                    tracing::warn!(
                        peer_id = %peer_id,
                        collection = %col_name,
                        error = %e,
                        "Failed to send SE artifacts to replicator"
                    );
                }
            }
        }
    }

    Ok(())
}

/// What one document's retry did, as the retry pass counts it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RetryOutcome {
    /// The marker's work is done: its heads were sent, or nothing is owed.
    Replayed,
    /// The peer holds no `share` on the document here: nothing was sent and
    /// its marker is cleared. The pass counts this as neither progress nor
    /// failure.
    NotShared,
}

/// Retry pushing a single document's composite heads to a replicator peer.
#[allow(clippy::too_many_arguments)]
pub async fn retry_doc<S, T>(
    transport: &T,
    db: &DB<S>,
    document_acp: Option<&dyn DocumentACP>,
    peer_id: &PeerId,
    doc_id: &str,
    collection_id: &str,
    marker_generation: u64,
    replicator: &p2p::ReplicatorInfo,
    matcher: &dyn p2p::replicator::ReplicationFilterMatcher,
    car_authority: &p2p::sync::HeadHintCarAuthority,
) -> crate::Result<RetryOutcome>
where
    S: Store + 'static,
    T: P2PTransport,
{
    let network = db.network()?;
    let local_peer_id = transport.local_peer_id().to_string();
    let doc_short_id = {
        let txn = db.new_txn(true).await?;
        let systemstore = txn.systemstore()?;
        match crate::docid::map::get_doc_ref(&systemstore, doc_id).await? {
            Some(doc_ref) => doc_ref.doc_short_id,
            None => {
                return crate::merge::push_docs_common::complete_document_retry_if_absent(
                    db,
                    peer_id.as_str(),
                    doc_id,
                    collection_id,
                    marker_generation,
                )
                .await
                .map(|()| RetryOutcome::Replayed)
                .map_err(crate::Error::from);
            }
        }
    };
    let resolved_collection;
    let collection_id = if collection_id.is_empty() {
        resolved_collection =
            crate::merge::push_docs_common::resolve_collection_id_for_doc(db, doc_id)
                .await?
                .ok_or_else(|| format!("collection for document '{doc_id}' not found"))?;
        resolved_collection.as_str()
    } else {
        collection_id
    };
    // A removed collection owes nothing. A document marker names its collection only once resolved.
    if !replicator.collections.is_empty()
        && !replicator.collections.iter().any(|id| id == collection_id)
    {
        tracing::info!(
            peer = %peer_id,
            doc_id,
            collection_id,
            "retry marker cleared: collection no longer replicated"
        );
        return db
            .peerstore()
            .complete_retry_scope(
                peer_id.as_str(),
                doc_id,
                collection_id,
                false,
                marker_generation,
                &[],
            )
            .await
            .map(|_| RetryOutcome::Replayed)
            .map_err(crate::Error::from);
    }
    let collection = db
        .find_collection_by_id(collection_id)?
        .ok_or_else(|| crate::Error::CollectionNotFound(collection_id.to_owned()))?;
    let deciding = follow::Deciding::of(db, &collection)
        .map_err(|source| crate::Error::ReplicationRetryFilter(Box::new(source)))?;
    let decision = {
        let txn = db.new_txn(true).await?;
        let datastore = txn.datastore()?;
        let systemstore = txn.systemstore()?;
        follow::ReplicaFilter::new(&datastore, &systemstore, matcher, replicator)
            .decide(&collection, &deciding, doc_short_id)
            .await
            .map_err(|source| crate::Error::ReplicationRetryFilter(Box::new(source)))?
    };
    let heads = RetryHeads {
        transport,
        db,
        network: &network,
        peer_id,
        car_authority,
    };
    match decision {
        follow::Decision::Take => {}
        follow::Decision::Refuse => {
            if deciding.parent.is_some() {
                tracing::info!(
                    peer = %peer_id,
                    chunk = doc_id,
                    "filtered replicator: chunk retry cleared, its parent is not sent"
                );
            }
            return db
                .peerstore()
                .complete_retry_scope(
                    peer_id.as_str(),
                    doc_id,
                    collection_id,
                    false,
                    marker_generation,
                    &[],
                )
                .await
                .map(|_| RetryOutcome::Replayed)
                .map_err(crate::Error::from);
        }
        follow::Decision::TakeWithParent(parent) => {
            let parent_collection = deciding
                .parent
                .as_ref()
                .ok_or_else(|| format!("chunk {doc_id} has a parent but no parent collection"))?;
            let sent = send_parent_first(
                &heads,
                document_acp,
                &local_peer_id,
                parent_collection,
                &parent,
            )
            .await
            // Keep the transport prefix first so the retry sweep recognizes it.
            .map_err(|source| crate::Error::ReplicationRetryParent {
                parent: parent.doc_id.clone(),
                chunk: doc_id.to_owned(),
                source: Box::new(source),
            })?;
            if !sent {
                // Its parent has no head to send, so the chunk would arrive alone.
                tracing::warn!(
                    peer = %peer_id,
                    chunk = doc_id,
                    parent = %parent.doc_id,
                    "filtered replicator: chunk retry cleared, its parent has no readable head"
                );
                return db
                    .peerstore()
                    .complete_retry_scope(
                        peer_id.as_str(),
                        doc_id,
                        collection_id,
                        false,
                        marker_generation,
                        &[],
                    )
                    .await
                    .map(|_| RetryOutcome::Replayed)
                    .map_err(crate::Error::from);
            }
        }
    }
    // A peer that may not be sent the document is owed nothing: a change in
    // this node's log that gives it share offers the document again. A peer
    // that is not connected proves no identity, and its send below fails as
    // unreachable, so it is not asked.
    let connected = transport
        .connected_peers()
        .await
        .is_ok_and(|peers| peers.contains(peer_id));
    if connected {
        match super::push_docs_share::SendCheck::new(db, peer_id)
            .allows(collection_id, doc_id)
            .await
        {
            SendDecision::Send => {}
            SendDecision::NotShared => {
                return db
                    .peerstore()
                    .complete_retry_scope(
                        peer_id.as_str(),
                        doc_id,
                        collection_id,
                        false,
                        marker_generation,
                        &[],
                    )
                    .await
                    .map(|_| RetryOutcome::NotShared)
                    .map_err(crate::Error::from);
            }
            SendDecision::Undecided => {
                return Err(format!("document {doc_id}: {UNPROVED}").into());
            }
        }
    }
    let creator = resolve_push_creator(document_acp, &collection, doc_id, &local_peer_id).await;
    let attempted_heads = heads
        .send(doc_id, doc_short_id, collection_id, &creator)
        .await?
        .attempted;
    crate::merge::push_docs_common::complete_document_retry_if_current(
        db,
        peer_id.as_str(),
        doc_id,
        collection_id,
        doc_short_id,
        &attempted_heads,
        marker_generation,
    )
    .await
    .map(|()| RetryOutcome::Replayed)
}

/// Sends the parent's heads unless the peer already acknowledged them.
/// Returns whether the parent is on the peer.
async fn send_parent_first<S, T>(
    heads: &RetryHeads<'_, S, T>,
    document_acp: Option<&dyn DocumentACP>,
    local_peer_id: &str,
    parent_collection: &crate::collection::Collection,
    parent: &follow::ParentRef,
) -> crate::Result<bool>
where
    S: Store + 'static,
    T: P2PTransport,
{
    let (db, peer_id) = (heads.db, heads.peer_id);
    let parent_ids = std::slice::from_ref(&parent.doc_id);
    let delivered = crate::merge::replication_ack::document_heads_acknowledged(
        db,
        peer_id.as_str(),
        parent_collection.name(),
        parent_ids,
    )
    .await?;
    if delivered.first() == Some(&true) {
        return Ok(true);
    }
    let creator = resolve_push_creator(
        document_acp,
        parent_collection,
        &parent.doc_id,
        local_peer_id,
    )
    .await;
    let sent = heads
        .send(
            &parent.doc_id,
            parent.doc_short_id,
            parent_collection.collection_id(),
            &creator,
        )
        .await?;
    if sent.sent == 0 {
        return Ok(false);
    }
    let sent: Vec<String> = sent.attempted.iter().map(ToString::to_string).collect();
    db.peerstore()
        .record_acknowledged_heads(
            peer_id.as_str(),
            &parent.doc_id,
            parent_collection.collection_id(),
            false,
            &sent,
        )
        .await?;
    Ok(true)
}

/// The heads one retry read, and how many of their blocks it sent.
struct SentHeads {
    attempted: Vec<cid::Cid>,
    sent: usize,
}

struct RetryHeads<'a, S, T>
where
    S: Store + 'static,
    T: P2PTransport,
{
    transport: &'a T,
    db: &'a DB<S>,
    network: &'a p2p::network::Network,
    peer_id: &'a PeerId,
    car_authority: &'a p2p::sync::HeadHintCarAuthority,
}

impl<S, T> RetryHeads<'_, S, T>
where
    S: Store + 'static,
    T: P2PTransport,
{
    async fn send(
        &self,
        doc_id: &str,
        doc_short_id: u64,
        collection_id: &str,
        creator: &str,
    ) -> crate::Result<SentHeads> {
        let (transport, db, peer_id) = (self.transport, self.db, self.peer_id);
        let headstore = storage::stores::Headstore::new(db.store().clone());
        let head_txn = headstore.new_txn(true).await?;
        let blockstore_view = storage::stores::Blockstore::new(db.store().clone(), true);
        let block_txn = blockstore_view.new_txn(true).await?;
        let mut attempted_heads =
            load_latest_composite_head_cids(&*head_txn, &*block_txn, doc_short_id).await;
        attempted_heads.sort_unstable();
        let mut successful_blocks = 0usize;
        for head_cid in attempted_heads.iter().copied() {
            let block_data = match block_txn.get(&head_cid.to_bytes()).await {
                Ok(Some(data)) => data,
                _ => continue,
            };
            let _car_grant = self
                .car_authority
                .register(peer_id.clone(), head_cid)
                .ok_or_else(|| format!("selective CAR authority full for retry head {head_cid}"))?;
            let mut request = PushLogRequest::new(
                doc_id.to_string(),
                Bytes::from(head_cid.to_bytes()),
                collection_id.to_string(),
                creator.to_string(),
                block_data,
            );
            p2p::signing::sign_with_transport(transport, &mut request).map_err(|source| {
                crate::Error::ReplicationRetryTransport {
                    context: format!(
                        "failed to sign replay block after {successful_blocks} successful block(s)"
                    ),
                    source,
                }
            })?;
            if super::push_docs_replay::remaining_retry_after(&db.peerstore(), peer_id)
                .await?
                .is_some()
            {
                return Err(crate::Error::Other(
                    p2p::error::RATE_LIMITED_MESSAGE.to_string(),
                ));
            }
            let sent =
                super::push_docs_network::send_pushlog(self.network, transport, peer_id, request);
            match sent.await {
                Ok(reply) if reply.err_message.is_some() => {
                    self.car_authority.record_reply(&reply);
                    super::push_docs_replay::persist_retry_after(&db.peerstore(), peer_id, &reply)
                        .await?;
                    return Err(crate::Error::Other(format!(
                        "peer rejected replay after {successful_blocks} successful block(s): {}",
                        reply
                            .err_message
                            .as_deref()
                            .unwrap_or("unknown pushlog error")
                    )));
                }
                Ok(_) => {
                    successful_blocks += 1;
                    p2p::model_trace!(Ack {
                        doc: doc_id,
                        receiver: peer_id.as_str(),
                        head: head_cid.to_string(),
                    });
                }
                Err(error) => {
                    let prefix = if error.is_connection_like() {
                        p2p::error::TRANSPORT_UNAVAILABLE_PREFIX
                    } else {
                        "replay push failed"
                    };
                    return Err(crate::Error::ReplicationRetryTransport {
                        context: format!("{prefix} after {successful_blocks} successful block(s)"),
                        source: error,
                    });
                }
            }
        }
        Ok(SentHeads {
            attempted: attempted_heads,
            sent: successful_blocks,
        })
    }
}

/// Rederive and announce every current collection head for a dirty collection
/// scope. No CID is retained in durable sender state.
pub async fn retry_collection_commit<S, T>(
    transport: &T,
    db: &DB<S>,
    peer_id: &PeerId,
    collection_id: &str,
    marker_generation: u64,
    car_authority: &p2p::sync::HeadHintCarAuthority,
) -> crate::Result<()>
where
    S: Store + 'static,
    T: P2PTransport,
{
    let network = db.network()?;
    let creator = transport.local_peer_id().to_string();
    let txn = db.new_txn(true).await?;
    let systemstore = txn.systemstore()?;
    let headstore = txn.headstore()?;
    let block_txn = txn.blockstore()?;
    let short_id =
        crate::collection::require_persisted_collection_short_id(&systemstore, collection_id)
            .await?;
    let mut heads =
        crate::merge::push_docs_common::load_collection_head_cids(&headstore, short_id).await?;
    heads.sort_unstable();
    for cid in heads.iter().copied() {
        let block_data = block_txn
            .get(&cid.to_bytes())
            .await?
            .ok_or_else(|| format!("current collection head {cid} is missing"))?;
        let _car_grant = car_authority
            .register(peer_id.clone(), cid)
            .ok_or_else(|| format!("selective CAR authority full for collection head {cid}"))?;
        let mut request = PushLogRequest::new(
            String::new(),
            Bytes::from(cid.to_bytes()),
            collection_id.to_string(),
            creator.clone(),
            block_data,
        );
        p2p::signing::sign_with_transport(transport, &mut request).map_err(|source| {
            crate::Error::ReplicationRetryTransport {
                context: format!("failed to sign current collection head {cid}"),
                source,
            }
        })?;
        if super::push_docs_replay::remaining_retry_after(&db.peerstore(), peer_id)
            .await?
            .is_some()
        {
            return Err(crate::Error::Other(
                p2p::error::RATE_LIMITED_MESSAGE.to_string(),
            ));
        }
        let sent = super::push_docs_network::send_pushlog(&network, transport, peer_id, request);
        match sent.await {
            Ok(reply) if reply.err_message.is_some() => {
                super::push_docs_replay::persist_retry_after(&db.peerstore(), peer_id, &reply)
                    .await?;
                return Err(crate::Error::Other(format!(
                    "peer rejected current collection head {cid}: {}",
                    reply
                        .err_message
                        .as_deref()
                        .unwrap_or("unknown pushlog error")
                )));
            }
            Ok(_) => {}
            Err(source) => {
                return Err(crate::Error::ReplicationRetryTransport {
                    context: format!("collection head {cid} push failed"),
                    source,
                });
            }
        }
    }
    drop(txn);
    crate::merge::push_docs_common::complete_collection_retry_if_current(
        db,
        peer_id.as_str(),
        collection_id,
        &heads,
        marker_generation,
    )
    .await
    .map_err(crate::Error::from)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scanned_docs() -> Vec<(String, String)> {
        vec![
            ("Users".to_string(), "doc-a".to_string()),
            ("Users".to_string(), "doc-b".to_string()),
            ("Posts".to_string(), "doc-c".to_string()),
        ]
    }

    fn retain_allowlisted(
        scanned: &[(String, String)],
        allowlist: Option<&[(String, String)]>,
    ) -> Vec<(String, String)> {
        let index = allowlist_index(allowlist);
        scanned
            .iter()
            .filter(|(collection, doc_id)| {
                document_is_allowlisted(collection, doc_id, index.as_ref())
            })
            .cloned()
            .collect()
    }

    #[test]
    fn allowlist_path_only_considers_named_docs() {
        let allowlist = [
            ("Users".to_string(), "doc-a".to_string()),
            ("Posts".to_string(), "missing-doc".to_string()),
        ];
        let considered = retain_allowlisted(&scanned_docs(), Some(&allowlist));
        assert_eq!(considered, vec![("Users".to_string(), "doc-a".to_string())]);
        assert_eq!(
            unique_collection_names(&allowlist),
            vec!["Users".to_string(), "Posts".to_string()]
        );
    }

    #[test]
    fn missing_allowlist_considers_every_scanned_doc() {
        let considered = retain_allowlisted(&scanned_docs(), None);
        assert_eq!(considered, scanned_docs());
    }
}
