//! Bringing a node's persisted replicators and document subscriptions back
//! after a restart.

use std::sync::Arc;

use p2p::sync::SyncCoordinator;
use p2p::{DynTransport, P2PTransport};
use rapidhash::{HashSetExt, RapidHashSet};

/// Restore persisted replicators into the coordinator and resubscribe persisted
/// document topics, returning the document ids that were resubscribed.
///
/// The document subscriptions go back through `P2PTransport::subscribe`, so
/// the body names no transport.
pub async fn restore_p2p_state<S>(
    store: Arc<S>,
    pool: Option<&workers::Pool>,
    transport: &DynTransport,
    coordinator: &Arc<SyncCoordinator>,
    pusher: Option<&Arc<dyn crate::TransportDocPusher>>,
) -> RapidHashSet<String>
where
    S: storage::corekv::Store + Send + Sync + 'static,
{
    restore_p2p_state_erased(
        storage::DynStore::into_dyn_arc(store),
        pool,
        transport,
        coordinator,
        pusher,
    )
    .await
}

async fn restore_p2p_state_erased(
    store: Arc<storage::DynStore>,
    pool: Option<&workers::Pool>,
    transport: &DynTransport,
    coordinator: &Arc<SyncCoordinator>,
    pusher: Option<&Arc<dyn crate::TransportDocPusher>>,
) -> RapidHashSet<String> {
    // The peerstore is read on the database's workers, like every other
    // storage call; only the coordinator and transport work runs here.
    let (replicators, documents) = match workers::run_on(
        pool,
        workers::Target::LeastLoaded,
        move || async move {
            let peerstore = storage::stores::Peerstore::new(store);
            let replicators = match peerstore.list_replicators().await {
                Ok(entries) => {
                    let mut with_incarnation = Vec::with_capacity(entries.len());
                    for (peer_id, data) in entries {
                        let incarnation = peerstore
                            .get_replicator_incarnation(&peer_id)
                            .await
                            .ok()
                            .flatten();
                        with_incarnation.push((peer_id, data, incarnation));
                    }
                    Ok(with_incarnation)
                }
                Err(error) => Err(error),
            };
            (replicators, peerstore.load_documents().await)
        },
    )
    .await
    {
        Ok(loaded) => loaded,
        Err(error) => {
            tracing::warn!(error = %error.report("P2P state restore"), "failed to load persisted P2P state");
            return RapidHashSet::new();
        }
    };

    match replicators {
        Ok(entries) => {
            for (peer_id_str, data, incarnation) in entries {
                let Some(mut replicator) = crate::restored_replicator(pusher, &peer_id_str, &data)
                else {
                    continue;
                };
                replicator.incarnation = incarnation;
                let peer_id = p2p::transport::PeerId::new(replicator.peer_id_str().to_string());
                // Restore the complete durable record. Reconstructing it from
                // collection IDs silently discarded filters and addresses, so
                // an idempotent post-restart AddReplicator looked like a filter
                // change and launched a full existing-document replay. This
                // matches Go's loadAndPublishReplicators behavior: the
                // persisted replicator is the startup source of truth.
                if let Err(error) = coordinator
                    .create_replicator_info(&peer_id, replicator, false)
                    .await
                {
                    tracing::warn!(
                        peer_id = %peer_id,
                        error = %error,
                        "failed to restore persisted P2P replicator"
                    );
                }
            }
        }
        Err(error) => {
            tracing::warn!(error = %error, "failed to load persisted P2P replicators")
        }
    }

    let mut restored_doc_ids = RapidHashSet::new();
    match documents {
        Ok(doc_ids) => {
            let followed = coordinator.followed_documents();
            for doc_id in doc_ids {
                followed.insert(doc_id.clone(), ());
                if let Err(error) = transport
                    .subscribe(p2p::topics::DefraTopic::document(&doc_id))
                    .await
                {
                    tracing::warn!(
                        doc_id = %doc_id,
                        error = %error,
                        "failed to restore P2P document subscription"
                    );
                }
                restored_doc_ids.insert(doc_id);
            }
        }
        Err(error) => {
            tracing::warn!(error = %error, "failed to load persisted P2P document subscriptions");
        }
    }

    restored_doc_ids
}
