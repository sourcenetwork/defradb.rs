//! Go-compatible encrypted index endpoint handlers.
//!
//! Route pattern: /api/v0/collections/{name}/encrypted-indexes

use axum::{
    extract::{Path, State},
    http::{HeaderMap, StatusCode},
    Json,
};
use serde::Deserialize;

use crate::error::{http_error_from_backend_error, HttpError};
use crate::handlers::txn_header::call_context;
use crate::identity_extractor::ExtractIdentity;
use crate::nac_guard::require_permission;
use crate::router::{AppState, EncryptedIndexInfo, NodePermission};
use crate::validation::validate_identifier;

/// Go-compatible request to add an encrypted index.
#[derive(Debug, Deserialize)]
pub struct GoAddEncryptedIndexRequest {
    /// Field name to create the encrypted index on.
    #[serde(rename = "FieldName")]
    pub field_name: Option<String>,
}

/// An encrypted index as Go lists it: every one is an equality index.
fn equality(collection: &str, field_name: String) -> EncryptedIndexInfo {
    EncryptedIndexInfo {
        collection: collection.to_owned(),
        field_name,
        index_type: "equality".to_owned(),
    }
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
) -> Result<Json<EncryptedIndexInfo>, HttpError> {
    let client = state.require_encrypted_index()?;
    let context = call_context(&identity, &headers)?;

    validate_identifier(&collection).map_err(|_| {
        HttpError::BadRequest(format!(
            "invalid collection name '{}': must match [A-Za-z_][A-Za-z0-9_]*",
            collection
        ))
    })?;

    // Field name can come from body or path segment
    let field_name = body
        .and_then(|b| b.field_name.clone())
        .ok_or_else(|| HttpError::BadRequest("field_name is required".into()))?;

    client
        .add_encrypted_index(&context, &collection, &field_name)
        .await
        .map_err(http_error_from_backend_error)?;

    Ok(Json(equality(&collection, field_name)))
}

/// List encrypted indexes for a collection (Go-compatible route).
///
/// GET /api/v0/collections/{name}/encrypted-indexes
pub async fn go_list_encrypted_indexes(
    State(state): State<AppState>,
    identity: ExtractIdentity,
    headers: HeaderMap,
    Path(collection): Path<String>,
) -> Result<Json<Vec<EncryptedIndexInfo>>, HttpError> {
    let client = state.require_encrypted_index()?;
    let context = call_context(&identity, &headers)?;

    validate_identifier(&collection).map_err(|_| {
        HttpError::BadRequest(format!(
            "invalid collection name '{}': must match [A-Za-z_][A-Za-z0-9_]*",
            collection
        ))
    })?;

    let fields = client
        .encrypted_indexes(&context, &collection)
        .await
        .map_err(http_error_from_backend_error)?;

    Ok(Json(
        fields
            .into_iter()
            .map(|field| equality(&collection, field))
            .collect(),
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
) -> Result<Json<std::collections::BTreeMap<String, Vec<EncryptedIndexInfo>>>, HttpError> {
    require_permission(&state, &identity, NodePermission::EncryptedIndexListAll).await?;

    let client = state.require_encrypted_index()?;
    let context = call_context(&identity, &headers)?;

    let indexes = client
        .all_encrypted_indexes(&context)
        .await
        .map_err(|error| HttpError::Internal(error.to_string()))?;

    // Go answers with the indexes by collection name.
    let mut by_collection = std::collections::BTreeMap::<String, Vec<EncryptedIndexInfo>>::new();
    for (collection, fields) in indexes {
        let infos = fields.into_iter().map(|field| equality(&collection, field));
        by_collection
            .entry(collection.clone())
            .or_default()
            .extend(infos);
    }
    Ok(Json(by_collection))
}

/// Delete an encrypted index (Go-compatible route).
///
/// DELETE /api/v0/collections/{name}/encrypted-indexes/{field}
pub async fn go_delete_encrypted_index(
    State(state): State<AppState>,
    identity: ExtractIdentity,
    headers: HeaderMap,
    Path((collection, field)): Path<(String, String)>,
) -> Result<StatusCode, HttpError> {
    let client = state.require_encrypted_index()?;
    let context = call_context(&identity, &headers)?;

    validate_identifier(&collection).map_err(|_| {
        HttpError::BadRequest(format!(
            "invalid collection name '{}': must match [A-Za-z_][A-Za-z0-9_]*",
            collection
        ))
    })?;

    client
        .delete_encrypted_index(&context, &collection, &field)
        .await
        .map_err(http_error_from_backend_error)?;

    Ok(StatusCode::OK)
}
