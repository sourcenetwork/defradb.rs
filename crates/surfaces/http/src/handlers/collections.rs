//! Collection REST endpoint handlers.
//!
//! These handlers extract identity from the Authorization header and pass it
//! to the REST operations layer for ACP (Access Control Policy) enforcement.
//!
//! All endpoints enforce NAC permissions when NAC is enabled.

use axum::{
    extract::{Path, Query, State},
    http::{HeaderMap, StatusCode},
    Json,
};
use db::client::serve;
use db::client::wire::{CountAnswer, ExistsAnswer, PurgeDocumentsBody};
use query::rest::{CollectionDocIdsPage, CollectionDocIdsPagination};
use rapidhash::RapidHashMap;
use serde::{Deserialize, Serialize};

use crate::error::HttpError;
use crate::handlers::collection_selector::CollectionSelectorQuery;
use crate::handlers::txn_header::{call_context, rest_for_request};
use crate::identity_extractor::ExtractIdentity;
use crate::router::AppState;

const DEFAULT_DOC_IDS_LIMIT: usize = 100;
const MAX_DOC_IDS_LIMIT: usize = 1000;

/// Response for listing document IDs in a collection.
#[derive(Debug, Clone, Serialize)]
pub struct CollectionDocIdsResponse {
    pub doc_ids: Vec<String>,
    pub total: usize,
    pub has_more: bool,
    pub offset: usize,
    pub limit: usize,
}

impl From<CollectionDocIdsPage> for CollectionDocIdsResponse {
    fn from(page: CollectionDocIdsPage) -> Self {
        Self {
            has_more: page.has_more(),
            doc_ids: page.doc_ids,
            total: page.total,
            offset: page.offset,
            limit: page.limit,
        }
    }
}

fn parse_collection_doc_ids_pagination(
    params: &RapidHashMap<String, String>,
) -> crate::Result<CollectionDocIdsPagination> {
    let limit = match params.get("limit") {
        Some(raw) => {
            let limit = raw.parse::<usize>().map_err(|_| {
                HttpError::BadRequest(format!("'limit' must be a positive integer, got '{}'", raw))
            })?;
            if limit == 0 || limit > MAX_DOC_IDS_LIMIT {
                return Err(HttpError::BadRequest(format!(
                    "'limit' must be between 1 and {}",
                    MAX_DOC_IDS_LIMIT
                )));
            }
            limit
        }
        None => DEFAULT_DOC_IDS_LIMIT,
    };

    let offset = match params.get("offset") {
        Some(raw) => raw.parse::<usize>().map_err(|_| {
            HttpError::BadRequest(format!(
                "'offset' must be a non-negative integer, got '{}'",
                raw
            ))
        })?,
        None => 0,
    };

    Ok(CollectionDocIdsPagination { limit, offset })
}

/// The collection versions Go's selectors pick.
///
/// GET /api/v0/collections?name=Users&version_id=..&collection_id=..&get_inactive=true
pub async fn list_collections(
    State(state): State<AppState>,
    identity: ExtractIdentity,
    headers: HeaderMap,
    query: CollectionSelectorQuery,
) -> crate::Result<Json<Vec<schema::CollectionVersion>>> {
    let context = call_context(&identity, &headers)?;
    let collections =
        serve::get_collections(state.executor.as_ref(), &context, &query.into_selector()).await?;
    Ok(Json(collections))
}

/// Get document IDs in a collection.
///
/// GET /api/v0/collections/{name}?limit=100&offset=0
///
/// Returns a bounded page of document IDs and pagination metadata.
///
/// Requires `CollectionGet` permission when NAC is enabled.
pub async fn get_collection_doc_ids(
    State(state): State<AppState>,
    identity: ExtractIdentity,
    headers: HeaderMap,
    Path(name): Path<String>,
    Query(params): Query<RapidHashMap<String, String>>,
) -> crate::Result<Json<CollectionDocIdsResponse>> {
    let pagination = parse_collection_doc_ids_pagination(&params)?;
    let rest = rest_for_request(&state, &identity, &headers)?;

    match rest
        .get_collection_doc_ids_page(&name, pagination, identity.did())
        .await
    {
        Ok(page) => Ok(Json(page.into())),
        Err(e) => {
            tracing::warn!(collection = %name, error = %e, "Failed to list collection document IDs");
            Err(e.into())
        }
    }
}

/// Go's request body for patching the collections: the patch, as its text
/// or as the array itself, and the lens that migrates to the new versions.
#[derive(Debug, serde::Deserialize)]
pub struct PatchCollectionRequest {
    #[serde(rename = "Patch")]
    pub patch: serde_json::Value,
    #[serde(rename = "Migration", default)]
    pub migration: Option<lens::LensConfig>,
}

/// Patch the collections.
///
/// PATCH /api/v0/collections
pub async fn patch_collection(
    State(state): State<AppState>,
    identity: ExtractIdentity,
    headers: HeaderMap,
    Json(body): Json<PatchCollectionRequest>,
) -> crate::Result<StatusCode> {
    let context = call_context(&identity, &headers)?;
    serve::patch_collections(
        state.executor.as_ref(),
        &context,
        body.patch,
        body.migration,
    )
    .await?;
    Ok(StatusCode::OK)
}

/// Set the active collection version: the body is its version ID.
///
/// POST /api/v0/collections/default
pub async fn set_active(
    State(state): State<AppState>,
    identity: ExtractIdentity,
    headers: HeaderMap,
    body: axum::body::Bytes,
) -> crate::Result<StatusCode> {
    let context = call_context(&identity, &headers)?;
    let version_id = String::from_utf8(body.to_vec())
        .map_err(|_| HttpError::BadRequest("invalid UTF-8".into()))?;
    serve::set_active_collection(state.executor.as_ref(), &context, &version_id).await?;
    Ok(StatusCode::OK)
}

#[derive(Deserialize)]
struct TruncateCollectionRequest {
    filter: Option<serde_json::Value>,
}

/// Truncate all or matching documents in a collection. Go's
/// `collectionHandler.Truncate`.
///
/// DELETE /api/v0/collections/{name}/truncate
///
/// A body must carry a `filter`; without a body every document goes. The
/// core checks `CollectionTruncate` and the filter.
pub async fn truncate_collection(
    State(state): State<AppState>,
    identity: ExtractIdentity,
    headers: HeaderMap,
    Path(name): Path<String>,
    body: axum::body::Bytes,
) -> crate::Result<Json<()>> {
    let filter = if body.is_empty() {
        None
    } else {
        let request: TruncateCollectionRequest = serde_json::from_slice(&body)
            .map_err(|error| HttpError::BadRequest(format!("invalid request body: {error}")))?;
        Some(request.filter.unwrap_or(serde_json::Value::Null))
    };

    let context = call_context(&identity, &headers)?;
    serve::truncate_collection(state.executor.as_ref(), &context, &name, filter).await?;

    Ok(Json(()))
}

/// Hard-delete documents by DocID, in the request's transaction when it names
/// one. Go shinzo's `collectionHandler.PurgeDocuments`; block history is
/// always pruned unless the collection is branchable, so there is no
/// `pruneHistory` field.
///
/// DELETE /api/v0/collections/{name}/documents/purge
pub async fn purge_documents(
    State(state): State<AppState>,
    identity: ExtractIdentity,
    headers: HeaderMap,
    Path(name): Path<String>,
    body: axum::body::Bytes,
) -> crate::Result<Json<CountAnswer>> {
    let request: PurgeDocumentsBody = serde_json::from_slice(&body)
        .map_err(|error| HttpError::BadRequest(format!("invalid request body: {error}")))?;
    let context = call_context(&identity, &headers)?;
    let answer = serve::purge_documents(state.executor.as_ref(), &context, &name, &request).await?;
    Ok(Json(answer))
}

/// Check if a collection exists.
///
/// GET /api/v0/collections/{name}/exists
///
/// Returns `{"exists": true/false}`.
///
/// Requires `CollectionGet` permission when NAC is enabled.
pub async fn collection_exists(
    State(state): State<AppState>,
    identity: ExtractIdentity,
    Path(name): Path<String>,
) -> crate::Result<Json<ExistsAnswer>> {
    let client = state.require_collection_mgmt()?;
    Ok(Json(
        serve::collection_exists(client.as_ref(), &identity.context(), &name).await?,
    ))
}

/// Delete multiple collection versions.
///
/// DELETE /api/v0/collections/versions
///
/// Body: JSON array of version ID strings.
///
/// Requires `CollectionPatch` permission when NAC is enabled.
pub async fn delete_collection_versions(
    State(state): State<AppState>,
    identity: ExtractIdentity,
    Json(version_ids): Json<Vec<String>>,
) -> crate::Result<Json<serde_json::Value>> {
    let client = state.require_collection_mgmt()?;
    serve::delete_collection_versions(client.as_ref(), &identity.context(), version_ids).await?;

    Ok(Json(serde_json::json!({})))
}

/// Delete one or more collections by name (Go #4688 parity).
///
/// DELETE /api/v0/collections?name=Users,Books&active-only=true
///
/// Query parameters:
/// - `name` (required): comma-separated list of collection names.
/// - `active-only` (optional, default false): if true, deletes only the active
///   head version of each named collection; if false, deletes every version.
///
/// Requires `CollectionPatch` permission when NAC is enabled.
pub async fn delete_collections_by_names(
    State(state): State<AppState>,
    identity: ExtractIdentity,
    Query(params): Query<RapidHashMap<String, String>>,
) -> crate::Result<StatusCode> {
    let raw_names = params
        .get("name")
        .ok_or_else(|| HttpError::BadRequest("missing required 'name' query parameter".into()))?;

    let names: Vec<String> = raw_names.split(',').map(str::to_owned).collect();

    let active_only = match params.get("active-only") {
        Some(raw) => raw.parse::<bool>().map_err(|_| {
            HttpError::BadRequest(format!(
                "'active-only' must be true or false, got '{}'",
                raw
            ))
        })?,
        None => false,
    };

    let client = state.require_collection_mgmt()?;
    serve::delete_collections(client.as_ref(), &identity.context(), names, active_only).await?;

    Ok(StatusCode::OK)
}

#[cfg(test)]
#[path = "collections_tests.rs"]
mod tests;
