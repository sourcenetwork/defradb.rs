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
use crate::router::AppState;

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

pub(crate) async fn get(
    State(state): State<AppState>,
    headers: HeaderMap,
    query: Result<Query<StorageStatsQuery>, axum::extract::rejection::QueryRejection>,
) -> Result<Json<StorageStats>, HttpError> {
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
}
