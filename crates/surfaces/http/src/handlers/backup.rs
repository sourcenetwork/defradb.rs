//! Backup endpoint handlers.
//!
//! - Export: a block backup (`defra.backup.car.export`), streamed as the
//!   response body as the core writes it. The core authorizes the export
//!   and checks its documents before the first byte, so every refusal is an
//!   ordinary error response with no body; a failure after that ends the
//!   body without a trailer.
//! - Import: a JSON backup, which the core serves only in development mode
//!   and with the `DocumentUpdate` node permission. The handler keeps its
//!   body checks in front, so a malformed import is a 400 rather than the
//!   core's 403.

use axum::{
    body::{Body, Bytes},
    extract::State,
    http::{header, StatusCode},
    response::Response,
    Json,
};
use futures::StreamExt;
use serde::Deserialize;

use crate::error::HttpError;
use crate::identity_extractor::ExtractIdentity;
use crate::request_path::Server;
use crate::router::AppState;
use crate::validation::validate_collection_name;

/// Maximum number of collections that can be specified in export request.
const MAX_EXPORT_COLLECTIONS: usize = 100;

/// The content type of a backup file: a zstd-compressed CAR.
const BACKUP_CONTENT_TYPE: &str = "application/vnd.ipld.car+zstd";

/// Request body for export.
#[derive(Debug, Clone, Deserialize)]
pub struct ExportRequest {
    /// Collections to export (if empty, exports all).
    #[serde(default)]
    pub collections: Vec<String>,
    /// Write encryption keys in plaintext.
    #[serde(default, rename = "includeKeys")]
    pub include_keys: bool,
    /// Go's export format (`json` or `pretty`): only a block backup (`car`,
    /// or no format, as FFI reads an empty one) is written here.
    #[serde(default)]
    pub format: Option<String>,
    /// Go's file to write on the server: here the file is the response body,
    /// so a request naming one is refused, whatever its format.
    #[serde(default)]
    pub filepath: Option<String>,
}

impl ExportRequest {
    /// Why the request is not one for a block backup in the response body:
    /// a format other than `car` (refused as FFI refuses it), or a file to
    /// write, which with no format is a request for Go's default, JSON.
    fn refusal(&self) -> Option<String> {
        let format = self
            .format
            .as_deref()
            .filter(|format| !format.is_empty())
            .map(str::to_lowercase);
        match (format, &self.filepath) {
            (Some(format), _) if format != "car" => {
                Some(format!("unsupported export format: {format}"))
            }
            (None, Some(_)) => Some("unsupported export format: json".to_owned()),
            (Some(_), Some(_)) => Some(
                "unsupported export option: filepath (the backup is the response body)".to_owned(),
            ),
            _ => None,
        }
    }
}

/// Request body for Go-compatible import.
/// Go DefraDB expects: `{"filepath": "/path/to/backup.json"}`
#[derive(Debug, Clone, Deserialize)]
pub struct GoImportRequest {
    /// File path to import from (Go format).
    pub filepath: Option<String>,
}

/// Export a block backup.
///
/// POST /api/v0/backup/export
///
/// ```json
/// { "collections": ["Users", "Posts"], "includeKeys": false }
/// ```
///
/// The response body is the backup file. With node access control the
/// caller needs `backup-export`; without it only a node in development mode
/// exports.
pub async fn export(
    State(state): State<AppState>,
    identity: ExtractIdentity,
    Json(request): Json<ExportRequest>,
) -> crate::Result<Response> {
    let client = state.require_backup()?;

    if let Some(refusal) = request.refusal() {
        return Err(HttpError::BadRequest(refusal));
    }
    if request.collections.len() > MAX_EXPORT_COLLECTIONS {
        return Err(HttpError::BadRequest(format!(
            "too many collections specified (max: {})",
            MAX_EXPORT_COLLECTIONS
        )));
    }
    for col in &request.collections {
        validate_collection_name(col)?;
    }

    let options = db::backup::ExportOptions {
        collections: request.collections,
        include_keys: request.include_keys,
    };
    let stream = client.export_backup(&identity.context(), options).await?;
    let body = stream.into_chunks().map(|chunk| {
        chunk
            .map(Bytes::from)
            .map_err(|error| std::io::Error::other(error.to_string()))
    });

    Response::builder()
        .status(StatusCode::OK)
        .header(header::CONTENT_TYPE, BACKUP_CONTENT_TYPE)
        .body(Body::from_stream(body))
        .map_err(|e| HttpError::Internal(e.to_string()))
}

/// Import the database.
///
/// POST /api/v0/backup/import
///
/// This endpoint supports two formats:
///
/// 1. **Go DefraDB format**: JSON body with "filepath" field
///    `{"filepath": "/path/to/backup.json"}`
///    Note: File-based import is NOT supported in this HTTP implementation.
///    Use the direct data format instead.
///
/// 2. **Direct data format**: Raw backup JSON in request body
///    `{"CollectionName": [{"_docID": "...", ...}]}`
///
/// Requires `DocumentUpdate` permission when NAC is enabled, checked by the
/// core after its development check.
///
/// Returns HTTP 200 with empty body to match Go DefraDB behavior.
pub async fn import(
    State(state): State<AppState>,
    identity: ExtractIdentity,
    body: Bytes,
) -> crate::Result<StatusCode> {
    let client = state.require_backup()?;
    let context = identity.context();

    // Convert bytes to UTF-8 string
    let body_str = String::from_utf8(body.to_vec())
        .map_err(|_| HttpError::BadRequest("import data must be valid UTF-8".into()))?;

    if body_str.trim().is_empty() {
        return Err(HttpError::BadRequest("import data cannot be empty".into()));
    }

    // Try to parse as Go format first (filepath-based)
    if let Ok(go_request) = serde_json::from_str::<GoImportRequest>(&body_str) {
        if let Some(filepath) = go_request.filepath {
            // Go DefraDB expects file-based import, which we don't support
            return Err(HttpError::BadRequest(format!(
                "file-based import is not supported in HTTP mode. \
                 Go DefraDB requested filepath '{}'. \
                 Please send the backup data directly in the request body instead.",
                filepath
            )));
        }
    }

    // Validate that the body is valid JSON with expected structure
    let parsed: serde_json::Value = serde_json::from_str(&body_str)
        .map_err(|e| HttpError::BadRequest(format!("invalid JSON: {}", e)))?;

    // Backup data should be an object or array, not a primitive
    if !parsed.is_object() && !parsed.is_array() {
        return Err(HttpError::BadRequest(
            "backup data must be a JSON object or array".into(),
        ));
    }

    // Reject empty objects or arrays (but allow Go filepath format detection first)
    let is_empty = match &parsed {
        serde_json::Value::Object(obj) => {
            // Check if this looks like Go filepath format (has only filepath key)
            if obj.len() == 1 && obj.contains_key("filepath") {
                // Already handled above
                false
            } else {
                obj.is_empty()
            }
        }
        serde_json::Value::Array(arr) => arr.is_empty(),
        _ => false,
    };
    if is_empty {
        return Err(HttpError::BadRequest(
            "backup data is empty - nothing to import".into(),
        ));
    }

    // Each write goes through this server's request path, as the caller.
    let host = Server::autocommit(state.clone(), identity);
    client.import_backup(&context, &host, &body_str).await?;

    // Return empty body to match Go DefraDB behavior
    Ok(StatusCode::OK)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_export_request_reads_its_collections_and_include_keys() {
        let json = r#"{"collections": ["Users", "Posts"], "includeKeys": true}"#;
        let request: ExportRequest = serde_json::from_str(json).unwrap();
        assert_eq!(request.collections, ["Users", "Posts"]);
        assert!(request.include_keys);
    }

    #[test]
    fn an_empty_export_request_covers_everything_without_keys() {
        let request: ExportRequest = serde_json::from_str("{}").unwrap();
        assert!(request.collections.is_empty());
        assert!(!request.include_keys);
    }
}

#[cfg(test)]
#[path = "backup_import_tests.rs"]
mod import_tests;
