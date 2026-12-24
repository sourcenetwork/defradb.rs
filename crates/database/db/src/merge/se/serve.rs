//! Searchable-encryption serve side (replicator) and artifact receive helper.
//!
//! A replicator stores SE artifacts pushed by document owners and answers their
//! `QuerySEArtifactsRequest`s by byte-matching the request's search tags against
//! its locally stored artifacts (`fetch_doc_ids`). This is the consumer half of
//! Go's `internal/se` producer-consumer model.
//!
//! Both the standalone CLI and the node route inbound SE events here so
//! the serve/receive logic lives in one place.

use std::sync::Arc;

use p2p::message::{QuerySEArtifactsReply, QuerySEArtifactsRequest};
use p2p::transport::{DynResponseToken, DynTransport, P2PTransport, PeerId};
use storage::corekv::Store;
use storage::DynStore;

use super::receiver::receive_and_store_se as receive_and_store;
use super::storage::{fetch_doc_ids_se as fetch_doc_ids, FieldQuery};

#[cfg(not(target_arch = "wasm32"))]
fn pool_error(error: workers::Error) -> String {
    error.report("SE storage call").to_string()
}

macro_rules! run_on_pool {
    ($pool:expr, $body:expr) => {{
        #[cfg(not(target_arch = "wasm32"))]
        {
            workers::run_on($pool, workers::Target::LeastLoaded, move || $body)
                .await
                .map_err(pool_error)
        }
        #[cfg(target_arch = "wasm32")]
        {
            let _ = $pool;
            Ok::<_, String>($body.await)
        }
    }};
}

/// Handle an inbound `QuerySEArtifactsRequest` on the serving (replicator) node.
///
/// Opens a read transaction, byte-matches the request's search tags against
/// locally stored artifacts, and sends back a **signed** reply. On failure a
/// signed error reply is sent so the requester's correlator slot resolves
/// instead of timing out. The reply goes back on the request's stream when
/// `token` carries one.
pub async fn handle_query_request<S>(
    store: &Arc<S>,
    pool: Option<&workers::Pool>,
    transport: &DynTransport,
    peer_id: PeerId,
    request: QuerySEArtifactsRequest,
    token: Option<DynResponseToken>,
) where
    S: Store + 'static,
{
    handle_query_request_erased(
        DynStore::from_arc(Arc::clone(store)),
        pool,
        transport,
        peer_id,
        request,
        token,
    )
    .await
}

async fn handle_query_request_erased(
    store: DynStore,
    pool: Option<&workers::Pool>,
    transport: &DynTransport,
    peer_id: PeerId,
    request: QuerySEArtifactsRequest,
    token: Option<DynResponseToken>,
) {
    let query = request.clone();
    let built =
        run_on_pool!(pool, async move { build_reply(&store, &query).await }).and_then(|res| res);
    let reply = match built {
        Ok(doc_ids) => QuerySEArtifactsReply::success(&request.message_id, doc_ids),
        Err(error) => {
            tracing::warn!(
                peer_id = %peer_id,
                message_id = %request.message_id,
                collection_id = %request.collection_id,
                error = %error,
                "SE query serve failed; replying with error"
            );
            QuerySEArtifactsReply::error(&request.message_id, &error)
        }
    };

    let mut reply = reply;
    if let Err(error) = p2p::signing::sign_with_transport(transport, &mut reply) {
        tracing::warn!(peer_id = %peer_id, error = %error, "failed to sign SE query reply");
        return;
    }

    if let Err(error) = transport
        .send_se_query_response(&peer_id, token, reply)
        .await
    {
        tracing::warn!(peer_id = %peer_id, error = %error, "failed to send SE query reply");
    }
}

async fn build_reply(
    store: &DynStore,
    request: &QuerySEArtifactsRequest,
) -> std::result::Result<Vec<String>, String> {
    // Artifacts live in the datastore namespace, where truncate and purge
    // delete them (Go's `DatastoreSE` keys go through the datastore too).
    let txn = datastore::BasicTxn::new(store, 0, true)
        .await
        .map_err(|e| format!("failed to open SE read txn: {e}"))?;

    let queries: Vec<FieldQuery> = request
        .queries
        .iter()
        .map(|q| FieldQuery::new(&q.field_name, &q.index_id, q.search_tag.clone()))
        .collect();

    let doc_ids = fetch_doc_ids(&txn.datastore(), &request.collection_id, &queries)
        .await
        .map_err(|e| format!("SE artifact lookup failed: {e}"));
    // A read-only transaction has nothing to keep; discarding it cannot lose
    // a write, so a failure is only traced.
    if let Err(error) = txn.discard() {
        tracing::warn!(%error, "failed to discard a read-only transaction");
    }
    let doc_ids = doc_ids?;

    tracing::debug!(
        collection_id = %request.collection_id,
        query_count = queries.len(),
        match_count = doc_ids.len(),
        "served SE query"
    );

    Ok(doc_ids)
}

/// Receive, validate, and store SE artifacts pushed by a document owner.
///
/// Shared by the CLI and embedded event loops (both forward
/// `SEArtifactsReceived` here). Returns the stored doc IDs so callers can emit
/// `se_artifact_received` bus events.
pub async fn handle_artifacts_received<S>(
    store: &Arc<S>,
    pool: Option<&workers::Pool>,
    peer_id: &str,
    data: &[u8],
) -> Vec<String>
where
    S: Store + 'static,
{
    let (peer, data) = (peer_id.to_owned(), data.to_vec());
    let store = DynStore::from_arc(Arc::clone(store));
    let stored = run_on_pool!(
        pool,
        async move { store_artifacts(&store, &peer, &data).await }
    );
    stored.unwrap_or_else(|error| {
        tracing::warn!(peer_id = %peer_id, error = %error, "failed to receive SE artifacts");
        Vec::new()
    })
}

/// Receives, validates and stores `data` in one transaction: the stored doc
/// IDs, or none when it failed, which is logged.
async fn store_artifacts(store: &DynStore, peer_id: &str, data: &[u8]) -> Vec<String> {
    // The datastore namespace, as `build_reply` reads and truncate and purge
    // delete.
    let txn = match datastore::BasicTxn::new(store, 0, false).await {
        Ok(txn) => txn,
        Err(error) => {
            tracing::warn!(peer_id = %peer_id, error = %error, "failed to create SE artifact transaction");
            return Vec::new();
        }
    };

    let result = match receive_and_store(&mut txn.datastore(), data).await {
        Ok(result) => result,
        Err(error) => {
            tracing::warn!(peer_id = %peer_id, error = %error, "failed to receive SE artifacts");
            return Vec::new();
        }
    };

    if let Err(error) = txn.commit().await {
        tracing::warn!(peer_id = %peer_id, error = %error, "failed to commit SE artifacts");
        return Vec::new();
    }

    tracing::debug!(
        peer_id = %peer_id,
        collection_id = %result.collection_id,
        stored = result.stored,
        rejected = result.rejected,
        "stored incoming SE artifacts"
    );

    result.doc_ids
}
