use axum::extract::{rejection::QueryRejection, Query, State};
use axum::Json;
use db::database::storage_stats::StorageStats;
use defra_core::RequestContext;
use serde::Deserialize;
use storage::corekv::Store;

use crate::error::HttpError;
use crate::identity_extractor::ExtractIdentity;
use crate::router::AppState;

/// Read logical storage counts from the host's live database.
#[async_trait::async_trait]
pub trait StorageStatsOperations: Send + Sync {
    async fn storage_stats(
        &self,
        context: &RequestContext,
        versions: bool,
    ) -> db::Result<StorageStats>;
}

#[async_trait::async_trait]
impl<S> StorageStatsOperations for db::DB<S>
where
    S: Store + 'static,
{
    async fn storage_stats(
        &self,
        context: &RequestContext,
        versions: bool,
    ) -> db::Result<StorageStats> {
        self.storage_stats_as(context, versions).await
    }
}

#[derive(Deserialize)]
pub struct Options {
    #[serde(default)]
    versions: bool,
}

/// GET /api/v0/storage/stats
pub async fn get(
    State(state): State<AppState>,
    identity: ExtractIdentity,
    options: Result<Query<Options>, QueryRejection>,
) -> Result<Json<StorageStats>, HttpError> {
    let Query(options) =
        options.map_err(|_| HttpError::BadRequest("versions must be true or false".into()))?;
    let storage = state
        .storage_stats
        .as_ref()
        .ok_or_else(|| HttpError::ServiceUnavailable("storage stats are not available".into()))?;
    let report = storage
        .storage_stats(&identity.context(), options.versions)
        .await
        .map_err(|error| match error {
            db::Error::NotAuthorized { .. } => HttpError::Unauthorized(error.to_string()),
            error => {
                tracing::error!(%error, "storage stats scan failed");
                HttpError::Internal("could not collect storage stats".into())
            }
        })?;
    Ok(Json(report))
}
