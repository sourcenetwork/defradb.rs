//! Searchable-encryption artifact re-push interface and its worker-pool wrapper.

use std::sync::Arc;

use async_trait::async_trait;

/// Regenerates and re-pushes searchable-encryption artifacts for a document to
/// the collection's replicators.
///
/// Mirrors Go's `Coordinator.retrySEArtifacts` (`internal/se/coordinator_retry.go`):
/// the producer never stores SE artifacts locally, so on reconnect it regenerates
/// them from the document's current field values and re-pushes. Object-safe so the
/// embedded retry loop and the `defra_p2p_replicator_retry` FFI call can drive SE
/// re-push without naming the transport type.
#[cfg_attr(not(target_arch = "wasm32"), async_trait)]
#[cfg_attr(target_arch = "wasm32", async_trait(?Send))]
pub trait SeArtifactRepusher: defra_core::thread_bounds::MaybeSendSync {
    /// Regenerate SE artifacts for `doc_id` in `collection_id` and push them to
    /// the collection's replicators. A no-op when the collection has no encrypted
    /// indexes, no SE key is provisioned, or the document is absent.
    async fn regenerate_and_push_se_artifacts(&self, collection_id: &str, doc_id: &str);
}

/// `inner` as the retry sweep and the merge path hold it: on `pool` when the
/// database has one, as it is otherwise.
pub fn pooled_se_repusher(
    inner: Arc<dyn SeArtifactRepusher>,
    pool: Option<&workers::Pool>,
) -> Arc<dyn SeArtifactRepusher> {
    #[cfg(not(target_arch = "wasm32"))]
    if let Some(pool) = pool {
        return Arc::new(PooledSeRepusher {
            inner,
            pool: pool.clone(),
        });
    }
    // A browser's one worker is the page's thread: a call runs where it is
    // made.
    #[cfg(target_arch = "wasm32")]
    let _ = pool;
    inner
}

/// `inner`'s re-push, run on a pool's workers.
#[cfg(not(target_arch = "wasm32"))]
struct PooledSeRepusher {
    inner: Arc<dyn SeArtifactRepusher>,
    pool: workers::Pool,
}

#[cfg(not(target_arch = "wasm32"))]
#[async_trait]
impl SeArtifactRepusher for PooledSeRepusher {
    async fn regenerate_and_push_se_artifacts(&self, collection_id: &str, doc_id: &str) {
        let inner = Arc::clone(&self.inner);
        let (collection_id, doc_id) = (collection_id.to_owned(), doc_id.to_owned());
        let repushed = workers::run_on(
            Some(&self.pool),
            workers::Target::LeastLoaded,
            move || async move {
                inner
                    .regenerate_and_push_se_artifacts(&collection_id, &doc_id)
                    .await;
            },
        )
        .await;
        if let Err(error) = repushed {
            tracing::warn!(error = %error.report("SE artifact re-push"), "SE retry: the re-push did not run");
        }
    }
}
