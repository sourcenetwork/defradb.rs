//! Bringing a node's persisted replicators and document subscriptions back
//! after a restart.

use std::sync::Arc;

use blockstore::Blockstore;
use p2p::sync::SyncCoordinator;
use p2p::P2PTransport;
use rapidhash::{HashSetExt, RapidHashSet};

/// Restore persisted replicators into the coordinator and resubscribe persisted
/// document topics, returning the document ids that were resubscribed.
///
/// The document subscriptions go back through `P2PTransport::subscribe`, so
/// the body names no transport.
pub async fn restore_p2p_state<S, B, T>(
    store: Arc<S>,
    pool: Option<&workers::Pool>,
    transport: &T,
    coordinator: &Arc<SyncCoordinator<B, T>>,
    pusher: Option<&Arc<dyn crate::TransportDocPusher>>,
) -> RapidHashSet<String>
where
    S: storage::corekv::Store + Send + Sync + 'static,
    B: Blockstore + 'static,
    T: P2PTransport,
{
    let documents = restore_replicators(store, pool, coordinator, pusher).await;
    restore_document_subscriptions(transport, coordinator, documents).await
}

/// Restore grants before merge consumers start, without joining document topics
/// whose transport events need those consumers to be running.
pub(crate) async fn restore_replicators<S, B, T>(
    store: Arc<S>,
    pool: Option<&workers::Pool>,
    coordinator: &Arc<SyncCoordinator<B, T>>,
    pusher: Option<&Arc<dyn crate::TransportDocPusher>>,
) -> Vec<String>
where
    S: storage::corekv::Store + Send + Sync + 'static,
    B: Blockstore + 'static,
    T: P2PTransport,
{
    // The peerstore is read on the database's workers, like every other
    // storage call; only the coordinator and transport work runs here.
    let (replicators, documents) = match workers::run_on(
        pool,
        workers::Target::LeastLoaded,
        move || async move {
            let peerstore = storage::stores::Peerstore::new(store);
            (
                peerstore.list_replicators().await,
                peerstore.load_documents().await,
            )
        },
    )
    .await
    {
        Ok(loaded) => loaded,
        Err(error) => {
            tracing::warn!(error = %error.report("P2P state restore"), "failed to load persisted P2P state");
            return Vec::new();
        }
    };

    match replicators {
        Ok(entries) => {
            for (peer_id_str, data) in entries {
                let Some(replicator) = crate::restored_replicator(pusher, &peer_id_str, &data)
                else {
                    continue;
                };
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

    match documents {
        Ok(documents) => documents,
        Err(error) => {
            tracing::warn!(%error, "failed to load persisted P2P document subscriptions");
            Vec::new()
        }
    }
}

pub(crate) async fn restore_document_subscriptions<B, T>(
    transport: &T,
    coordinator: &Arc<SyncCoordinator<B, T>>,
    documents: Vec<String>,
) -> RapidHashSet<String>
where
    B: Blockstore + 'static,
    T: P2PTransport,
{
    let mut restored_doc_ids = RapidHashSet::new();
    let followed = coordinator.followed_documents();
    for doc_id in documents {
        followed.insert(doc_id.clone(), ());
        if let Err(error) = transport
            .subscribe(p2p::topics::DefraTopic::document(&doc_id))
            .await
        {
            tracing::warn!(%doc_id, %error, "failed to restore P2P document subscription");
        }
        restored_doc_ids.insert(doc_id);
    }
    restored_doc_ids
}
