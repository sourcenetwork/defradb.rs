//! Backup endpoint handlers.
//!
//! - Export: a block backup (`defra.backup.car.export`), streamed as the
//!   response body as the core writes it. The core authorizes the export
//!   and checks its documents before the first byte, so every refusal is an
//!   ordinary error response with no body; a failure after that ends the
//!   body without a trailer.
//! - Import: a block backup (`defra.backup.car.import`), the request body
//!   streamed into the core's import as it arrives. The core authorizes
//!   the import before the body's first byte is read; the body is bound by
//!   `max_backup_size` alone, counted as it is read, and by no request body
//!   limit or request timeout. The request timeout instead bounds the wait
//!   for each piece of the body: an upload that sends nothing for that long
//!   is refused, which ends the import.

use axum::{
    body::{Body, Bytes},
    extract::State,
    http::{header, HeaderMap, StatusCode},
    response::Response,
    Extension,
};
use db::client::serve::{BackupLimits, ChainUpload, ExportRequest, UploadCount};
use futures::StreamExt;

use crate::error::HttpError;
use crate::identity_extractor::ExtractIdentity;
use crate::router::{AppState, NodePermission};

/// The most bytes a full export's JSON request may take: a few collection
/// names, far under any body a node reads.
const MAX_REQUEST_BODY: usize = 1 << 20;

/// The content type of a backup file: a zstd-compressed CAR.
const BACKUP_CONTENT_TYPE: &str = "application/vnd.ipld.car+zstd";

/// The content type of an incremental export's request: a JSON request frame,
/// then the parent chain's entries (`defra.backup.car.incremental`).
const CHAIN_CONTENT_TYPE: &str = "application/vnd.defradb.backup-chain";

/// Whether `value` is the chain media type, case-insensitively, ignoring its
/// parameters: HTTP media-type names are case-insensitive and may carry
/// parameters after a semicolon.
fn is_chain_content_type(value: &str) -> bool {
    let media = value.split(';').next().map(str::trim).unwrap_or("");
    media.eq_ignore_ascii_case(CHAIN_CONTENT_TYPE)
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
    Extension(limits): Extension<ImportLimits>,
    identity: ExtractIdentity,
    headers: HeaderMap,
    body: Body,
) -> crate::Result<Response> {
    let is_chain = headers
        .get(header::CONTENT_TYPE)
        .and_then(|value| value.to_str().ok())
        .is_some_and(is_chain_content_type);
    // Who may export, and whether backups are on, before a byte of the body is
    // read (`defra.backup.car.access`, `defra.backup.car.incremental`).
    let client = state.require_backup()?;
    crate::query_context::check_node_access(&state, &identity, NodePermission::BackupExport)
        .await?;
    let context = identity.context();
    let (request, chain) = if is_chain {
        let mut spool = ChainUpload::begin(client.as_ref(), &context, limits.backup).await?;
        let mut upload = body.into_data_stream();
        while let Some(frame) = limits.next(&mut upload).await? {
            let bytes = frame
                .map_err(|error| HttpError::BadRequest(format!("backup upload failed: {error}")))?;
            spool.push(&bytes).await?;
        }
        let (request, chain) = spool.finish().await?;
        (request, Some(chain))
    } else {
        // A full backup's request is a small JSON body (`defra.backup.car
        // .export`): it is read a piece at a time, never held whole.
        let cap = limits.full_export.map_or(MAX_REQUEST_BODY as u64, |limit| {
            limit.min(MAX_REQUEST_BODY as u64)
        }) as usize;
        let mut upload = body.into_data_stream();
        let mut request_body = Vec::new();
        while let Some(frame) = upload.next().await {
            let bytes = frame
                .map_err(|error| HttpError::BadRequest(format!("backup upload failed: {error}")))?;
            if request_body.len().saturating_add(bytes.len()) > cap {
                return Err(HttpError::PayloadTooLarge(format!(
                    "an export request is larger than {cap} bytes"
                )));
            }
            request_body.extend_from_slice(&bytes);
        }
        (ExportRequest::of_json(&request_body)?, None)
    };
    let options = db::client::serve::export_options(request, chain).await?;
    let stream = client.export_backup(&context, options).await?;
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

/// What bounds a backup upload (`defra.backup.car.import.size`,
/// `defra.backup.car.import`), and a full export's request.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ImportLimits {
    pub backup: BackupLimits,
    /// The server's configured request body limit when nonzero: a full
    /// export's JSON request is bounded by the smaller of this and
    /// `MAX_REQUEST_BODY`.
    pub full_export: Option<u64>,
}

impl ImportLimits {
    /// Refuses an upload over the cap, or one the cap cannot bound before it
    /// starts because it does not declare its length.
    fn admit(self, headers: &HeaderMap) -> crate::Result<()> {
        let declared = headers
            .get(header::CONTENT_LENGTH)
            .and_then(|value| value.to_str().ok())
            .and_then(|value| value.parse::<u64>().ok());
        Ok(self.backup.admit(declared)?)
    }

    /// The next piece of `frames`, refused once the idle limit passes
    /// without one.
    async fn next<S>(self, frames: &mut S) -> crate::Result<Option<S::Item>>
    where
        S: futures::Stream + Unpin,
    {
        let Some(idle) = self.backup.idle else {
            return Ok(frames.next().await);
        };
        nuclei::time::timeout(idle, frames.next())
            .await
            .map_err(|_| self.backup.idle_refusal().into())
    }
}

/// Import a block backup.
///
/// POST /api/v0/backup/import
///
/// The request body is the backup file, streamed into the import as it
/// arrives. With node access control the caller needs `backup-import`;
/// without it only a node in development mode imports. Every refusal comes
/// before the body is read; a damaged file fails with the error the import
/// gives, and what was merged before it stays merged. An upload that sends
/// nothing for the request timeout is refused with 408, which ends the
/// import as a refused one.
///
/// Returns HTTP 200 with an empty body once the import is recorded.
pub async fn import(
    State(state): State<AppState>,
    Extension(limits): Extension<ImportLimits>,
    identity: ExtractIdentity,
    headers: HeaderMap,
    body: Body,
) -> crate::Result<StatusCode> {
    let client = state.require_backup()?;
    limits.admit(&headers)?;
    let mut upload = client.import_backup(&identity.context()).await?;
    let mut frames = body.into_data_stream();
    let mut count = UploadCount::new(limits.backup, None);
    loop {
        let frame = match limits.next(&mut frames).await {
            Ok(Some(frame)) => frame,
            Ok(None) => break,
            Err(error) => {
                upload.abort().await;
                return Err(error);
            }
        };
        let bytes = match frame {
            Ok(bytes) => bytes,
            Err(error) => {
                upload.abort().await;
                return Err(HttpError::BadRequest(format!(
                    "backup upload failed: {error}"
                )));
            }
        };
        if let Err(error) = count.take(bytes.len()) {
            upload.abort().await;
            return Err(error.into());
        }
        if let Err(error) = upload.push(bytes).await {
            upload.abort().await;
            return Err(error.into());
        }
    }
    upload.finish().await?;
    Ok(StatusCode::OK)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_chain_media_type_is_read_case_insensitively_with_parameters() {
        assert!(is_chain_content_type(CHAIN_CONTENT_TYPE));
        assert!(is_chain_content_type(
            "APPLICATION/VND.DEFRADB.BACKUP-CHAIN"
        ));
        assert!(is_chain_content_type(
            "Application/Vnd.Defradb.Backup-Chain; charset=utf-8"
        ));
        assert!(!is_chain_content_type(
            "application/vnd.defradb.backup-chain-extra"
        ));
        assert!(!is_chain_content_type("application/json"));
    }

    #[test]
    #[mantra_macros::req_test("defra.backup.car.import.size")]
    fn an_import_under_a_cap_declares_a_length_within_it() {
        let cap = ImportLimits {
            backup: BackupLimits::of_settings(10, 0),
            full_export: None,
        };
        let mut headers = HeaderMap::new();
        assert!(matches!(
            cap.admit(&headers),
            Err(HttpError::LengthRequired(_))
        ));
        headers.insert(header::CONTENT_LENGTH, "11".parse().unwrap());
        match cap.admit(&headers) {
            Err(HttpError::PayloadTooLarge(message)) => {
                assert_eq!(message, "backup is larger than max_backup_size: 10 bytes")
            }
            other => panic!("expected a 413, got {other:?}"),
        }
        headers.insert(header::CONTENT_LENGTH, "10".parse().unwrap());
        assert!(cap.admit(&headers).is_ok());
        let uncapped = ImportLimits {
            backup: BackupLimits::default(),
            full_export: None,
        };
        assert!(uncapped.admit(&HeaderMap::new()).is_ok());
    }
}
