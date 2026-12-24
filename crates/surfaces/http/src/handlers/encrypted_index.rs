//! Go-compatible encrypted index endpoint handlers.
//!
//! Route pattern: /api/v0/collections/{name}/encrypted-indexes

use std::collections::BTreeMap;

use axum::{
    extract::{Path, State},
    http::{HeaderMap, StatusCode},
    Json,
};
use db::client::serve;
use db::client::wire::EncryptedIndexAnswer;
use serde::Deserialize;

use crate::handlers::txn_header::call_context;
use crate::identity_extractor::ExtractIdentity;
use crate::router::AppState;

/// Go-compatible request to add an encrypted index.
#[derive(Debug, Deserialize)]
pub struct GoAddEncryptedIndexRequest {
    /// Field name to create the encrypted index on.
    #[serde(rename = "FieldName")]
    pub field_name: Option<String>,
}

/// Add an encrypted index (Go-compatible route).
///
/// POST /api/v0/collections/{name}/encrypted-indexes
pub async fn go_add_encrypted_index(
    State(state): State<AppState>,
    identity: ExtractIdentity,
    headers: HeaderMap,
    Path(collection): Path<String>,
    body: Option<Json<GoAddEncryptedIndexRequest>>,
) -> crate::Result<Json<EncryptedIndexAnswer>> {
    let client = state.require_encrypted_index()?;
    let context = call_context(&identity, &headers)?;
    let field_name = body.and_then(|body| body.field_name.clone());
    Ok(Json(
        serve::add_encrypted_index(client.as_ref(), &context, &collection, field_name).await?,
    ))
}

/// List encrypted indexes for a collection (Go-compatible route).
///
/// GET /api/v0/collections/{name}/encrypted-indexes
pub async fn go_list_encrypted_indexes(
    State(state): State<AppState>,
    identity: ExtractIdentity,
    headers: HeaderMap,
    Path(collection): Path<String>,
) -> crate::Result<Json<Vec<EncryptedIndexAnswer>>> {
    let client = state.require_encrypted_index()?;
    let context = call_context(&identity, &headers)?;
    Ok(Json(
        serve::encrypted_indexes(client.as_ref(), &context, &collection).await?,
    ))
}

/// List all encrypted indexes across all collections (Go-compatible route),
/// in the transaction the `x-defradb-tx` header names when given.
///
/// GET /api/v0/encrypted-indexes
pub async fn go_list_all_encrypted_indexes(
    State(state): State<AppState>,
    identity: ExtractIdentity,
    headers: HeaderMap,
) -> crate::Result<Json<BTreeMap<String, Vec<EncryptedIndexAnswer>>>> {
    let client = state.require_encrypted_index()?;
    let context = call_context(&identity, &headers)?;
    Ok(Json(
        serve::all_encrypted_indexes(client.as_ref(), &context).await?,
    ))
}

/// Delete an encrypted index (Go-compatible route).
///
/// DELETE /api/v0/collections/{name}/encrypted-indexes/{field}
pub async fn go_delete_encrypted_index(
    State(state): State<AppState>,
    identity: ExtractIdentity,
    headers: HeaderMap,
    Path((collection, field)): Path<(String, String)>,
) -> crate::Result<StatusCode> {
    let client = state.require_encrypted_index()?;
    let context = call_context(&identity, &headers)?;
    serve::delete_encrypted_index(client.as_ref(), &context, &collection, &field).await?;
    Ok(StatusCode::OK)
}
