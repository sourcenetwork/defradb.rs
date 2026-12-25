use axum::extract::{Query, State};
use axum::http::HeaderMap;
use axum::Json;
use db::database::storage_stats::StorageStats;
use serde::Deserialize;

use crate::error::HttpError;
use crate::handlers::txn_header::txn_id_from_headers;
use crate::identity_extractor::ExtractIdentity;
use crate::query_context::check_node_access;
use crate::router::{AppState, NodePermission};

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
    let stats = db::client::serve::storage_stats(scans, query.versions).await?;
    Ok(Json(stats))
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::Arc;

    use db::database::storage_stats::{StorageStatsScans, StorageStatsSource};

    use super::*;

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
