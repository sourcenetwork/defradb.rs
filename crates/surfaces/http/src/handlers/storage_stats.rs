use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Arc;

use axum::extract::{Query, State};
use axum::http::HeaderMap;
use axum::Json;
use db::database::storage_stats::StorageStats;
use serde::Deserialize;
use storage::corekv::Store;

use crate::error::HttpError;
use crate::handlers::txn_header::txn_id_from_headers;
use crate::identity_extractor::ExtractIdentity;
use crate::query_context::check_node_access;
use crate::router::{AppState, NodePermission};

#[async_trait::async_trait]
pub(crate) trait StorageStatsSource: Send + Sync {
    async fn storage_stats(&self, versions: bool) -> db::Result<StorageStats>;
}

#[async_trait::async_trait]
impl<S> StorageStatsSource for db::DB<S>
where
    S: Store + 'static,
{
    async fn storage_stats(&self, versions: bool) -> db::Result<StorageStats> {
        db::DB::storage_stats(self, versions).await
    }
}

/// The node's storage statistics source, scanned by one request at a time.
pub(crate) struct StorageStatsScans {
    source: Arc<dyn StorageStatsSource>,
    running: AtomicBool,
    refused: AtomicU64,
}

impl StorageStatsScans {
    pub(crate) fn new(source: Arc<dyn StorageStatsSource>) -> Self {
        Self {
            source,
            running: AtomicBool::new(false),
            refused: AtomicU64::new(0),
        }
    }

    /// Claims the only scan slot, or counts a refusal while a scan holds it.
    fn try_start(&self) -> Option<ScanSlot<'_>> {
        match self
            .running
            .compare_exchange(false, true, Ordering::Acquire, Ordering::Relaxed)
        {
            Ok(_) => Some(ScanSlot(&self.running)),
            Err(_) => {
                let refused_total = self.refused.fetch_add(1, Ordering::Relaxed) + 1;
                tracing::warn!(
                    refused_total,
                    "storage statistics scan refused while another runs"
                );
                None
            }
        }
    }
}

/// Releases the scan slot when the scan ends or its request is dropped.
struct ScanSlot<'a>(&'a AtomicBool);

impl Drop for ScanSlot<'_> {
    fn drop(&mut self) {
        self.0.store(false, Ordering::Release);
    }
}

#[derive(Deserialize)]
pub(crate) struct StorageStatsQuery {
    #[serde(default)]
    versions: bool,
}

/// GET /api/v0/storage/stats. No core operation runs to decide the caller's
/// node access to a scan, so the handler asks the core for `read-document`.
pub(crate) async fn get(
    State(state): State<AppState>,
    identity: ExtractIdentity,
    headers: HeaderMap,
    query: Result<Query<StorageStatsQuery>, axum::extract::rejection::QueryRejection>,
) -> crate::Result<Json<StorageStats>> {
    check_node_access(&state, &identity, NodePermission::DocumentRead).await?;
    if txn_id_from_headers(&headers)?.is_some() {
        return Err(HttpError::BadRequest(
            "storage statistics do not run in a transaction".into(),
        ));
    }
    let Query(query) =
        query.map_err(|_| HttpError::BadRequest("versions must be true or false".into()))?;
    let scans = state.storage_stats.as_ref().ok_or_else(|| {
        HttpError::ServiceUnavailable("storage statistics are not configured".into())
    })?;
    let _slot = scans.try_start().ok_or_else(|| {
        HttpError::ServiceUnavailable("a storage statistics scan is already running".into())
    })?;
    let stats = scans
        .source
        .storage_stats(query.versions)
        .await
        .map_err(|error| {
            tracing::error!(%error, "storage statistics scan failed");
            HttpError::Internal("storage statistics scan failed".into())
        })?;
    Ok(Json(stats))
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Empty;

    #[async_trait::async_trait]
    impl StorageStatsSource for Empty {
        async fn storage_stats(&self, _versions: bool) -> db::Result<StorageStats> {
            Ok(StorageStats::default())
        }
    }

    #[test]
    fn a_second_scan_is_refused_and_counted_until_the_first_ends() {
        let scans = StorageStatsScans::new(Arc::new(Empty));
        let first = scans.try_start().expect("the first scan starts");
        assert!(scans.try_start().is_none());
        assert!(scans.try_start().is_none());
        assert_eq!(scans.refused.load(Ordering::Relaxed), 2);
        drop(first);
        assert!(scans.try_start().is_some());
        assert_eq!(scans.refused.load(Ordering::Relaxed), 2);
    }

    /// Its first scan never ends; every later one answers at once.
    #[derive(Default)]
    struct FirstScanHangs {
        started: AtomicBool,
    }

    #[async_trait::async_trait]
    impl StorageStatsSource for FirstScanHangs {
        async fn storage_stats(&self, _versions: bool) -> db::Result<StorageStats> {
            if !self.started.swap(true, Ordering::SeqCst) {
                futures::future::pending::<()>().await;
            }
            Ok(StorageStats::default())
        }
    }

    fn stats_request() -> axum::http::Request<axum::body::Body> {
        axum::http::Request::builder()
            .uri("/api/v0/storage/stats")
            .body(axum::body::Body::empty())
            .expect("request builds")
    }

    #[nuclei::test]
    async fn the_route_refuses_a_second_scan_and_serves_the_next_after_the_first_is_dropped() {
        use tower::ServiceExt;

        let source = Arc::new(FirstScanHangs::default());
        let executor = Arc::new(crate::mock::MockQueryExecutor::new())
            as Arc<dyn query::executor::QueryExecutor>;
        let state = crate::router::AppStateBuilder::new(executor, edge::testing::edge())
            .with_storage_stats(Arc::new(StorageStatsScans::new(source.clone())))
            .build();
        let router = crate::router::create_router_with_state(state);

        let mut first = Box::pin(router.clone().oneshot(stats_request()));
        assert!(futures::poll!(&mut first).is_pending());
        assert!(source.started.load(Ordering::SeqCst), "the first scan runs");

        let second = router.clone().oneshot(stats_request()).await.unwrap();
        assert_eq!(second.status(), axum::http::StatusCode::SERVICE_UNAVAILABLE);
        let body = axum::body::to_bytes(second.into_body(), usize::MAX)
            .await
            .unwrap();
        let body = String::from_utf8_lossy(&body);
        assert!(
            body.contains("a storage statistics scan is already running"),
            "{body}"
        );

        drop(first);
        let next = router.oneshot(stats_request()).await.unwrap();
        assert_eq!(next.status(), axum::http::StatusCode::OK);
    }
}
