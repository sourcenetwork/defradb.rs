use axum::extract::{Query, State};
use axum::Json;
use db::database::storage_stats::StorageStats;
use serde::Deserialize;
use storage::corekv::Store;

use crate::error::HttpError;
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

#[derive(Deserialize)]
pub(crate) struct StorageStatsQuery {
    #[serde(default)]
    versions: bool,
}

pub(crate) async fn get(
    State(state): State<AppState>,
    query: Result<Query<StorageStatsQuery>, axum::extract::rejection::QueryRejection>,
) -> Result<Json<StorageStats>, HttpError> {
    let Query(query) =
        query.map_err(|_| HttpError::BadRequest("versions must be true or false".into()))?;
    let source = state.storage_stats.as_ref().ok_or_else(|| {
        HttpError::ServiceUnavailable("storage statistics are not configured".into())
    })?;
    let stats = source
        .storage_stats(query.versions)
        .await
        .map_err(|error| {
            tracing::error!(%error, "storage statistics scan failed");
            HttpError::Internal("storage statistics scan failed".into())
        })?;
    Ok(Json(stats))
}
