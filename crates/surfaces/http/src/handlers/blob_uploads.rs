//! Uploads of `Blob` values in parts (`defra.blob.upload`).

use std::time::Duration;

use axum::{
    body::Body,
    extract::{Path, State},
    http::{header, HeaderMap, StatusCode},
    Extension, Json,
};
use db::write::blob_upload::UploadProgress;
use db::write::blob_writer::WrittenBlob;
use db::BlobPart;
use futures::StreamExt;
use serde::{Deserialize, Serialize};

use crate::error::HttpError;
use crate::handlers::txn_header::txn_id_from_headers;
use crate::identity_extractor::ExtractIdentity;
use crate::router::AppState;

/// How many bytes of a part are gathered before a crossing to the pool.
pub(crate) const CHUNK: usize = 256 * 1024;

/// The body of `POST /api/v0/blobs`.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct BeginRequest {
    collection: String,
    field: String,
    size: u64,
}

/// The answer to a begun upload.
#[derive(Serialize)]
pub(crate) struct Begun {
    upload: String,
    received: u64,
}

/// How far an upload got, without its size.
#[derive(Serialize)]
pub(crate) struct Received {
    upload: String,
    received: u64,
}

/// How far an upload got.
#[derive(Serialize)]
pub(crate) struct Progress {
    upload: String,
    received: u64,
    size: u64,
}

/// The value a committed upload wrote.
#[derive(Serialize)]
pub(crate) struct Committed {
    hash: String,
    size: u64,
}

impl From<WrittenBlob> for Committed {
    fn from(written: WrittenBlob) -> Self {
        Self {
            hash: written.id.to_cid().to_string(),
            size: written.id.size(),
        }
    }
}

/// POST /api/v0/blobs: begins an upload of `size` bytes for a `Blob` field.
pub(crate) async fn begin(
    State(state): State<AppState>,
    identity: ExtractIdentity,
    headers: HeaderMap,
    Json(request): Json<BeginRequest>,
) -> crate::Result<(StatusCode, Json<Begun>)> {
    outside_a_transaction(&headers)?;
    let client = state.require_blob_uploads()?;
    let begun = client
        .begin_blob_upload(
            &identity.context(),
            &request.collection,
            &request.field,
            request.size,
        )
        .await?;
    Ok((
        StatusCode::CREATED,
        Json(Begun {
            upload: begun.upload,
            received: begun.received,
        }),
    ))
}

/// PATCH /api/v0/blobs/{upload}: takes the part of `upload` that
/// `Content-Range` names, its bytes as the body.
pub(crate) async fn upload_part(
    State(state): State<AppState>,
    Extension(idle): Extension<Option<Duration>>,
    identity: ExtractIdentity,
    headers: HeaderMap,
    Path(upload): Path<String>,
    body: Body,
) -> crate::Result<Json<Received>> {
    outside_a_transaction(&headers)?;
    let (start, len) = content_range(&headers)?;
    let client = state.require_blob_uploads()?;
    let mut part = client
        .blob_upload_part(&identity.context(), &upload, start, len)
        .await?;

    let mut frames = body.into_data_stream();
    let mut accepted = 0u64;
    let mut buffer: Vec<u8> = Vec::new();
    let mut overflow = false;
    loop {
        let frame = match next_frame(idle, &mut frames).await {
            Ok(Some(frame)) => frame,
            Ok(None) => break,
            Err(silent) => {
                flush(&mut part, &mut buffer).await?;
                return Err(silent);
            }
        };
        let bytes = match frame {
            Ok(bytes) => bytes,
            Err(error) => {
                // Whatever came in order stays in the upload.
                flush(&mut part, &mut buffer).await?;
                return Err(HttpError::BadRequest(format!(
                    "blob upload failed: {error}"
                )));
            }
        };
        let room = len - accepted;
        let take = u64::try_from(bytes.len()).unwrap_or(u64::MAX).min(room) as usize;
        buffer.extend_from_slice(&bytes[..take]);
        accepted += take as u64;
        if take < bytes.len() {
            overflow = true;
            break;
        }
        write_full_chunks(&mut part, &mut buffer).await?;
    }
    flush(&mut part, &mut buffer).await?;
    if overflow || accepted != len {
        let progress = part.progress();
        let received = progress
            .as_ref()
            .map_or(accepted, |progress| progress.received);
        return Err(HttpError::BadRequest(format!(
            "part does not match its Content-Range. Upload: {upload}, Received: {received}"
        )));
    }
    let progress = part
        .progress()
        .ok_or_else(|| HttpError::Internal("blob part is gone".into()))?;
    Ok(Json(Received {
        upload: progress.upload,
        received: progress.received,
    }))
}

/// GET /api/v0/blobs/{upload}: how far `upload` got.
pub(crate) async fn progress(
    State(state): State<AppState>,
    identity: ExtractIdentity,
    headers: HeaderMap,
    Path(upload): Path<String>,
) -> crate::Result<Json<Progress>> {
    outside_a_transaction(&headers)?;
    let client = state.require_blob_uploads()?;
    let UploadProgress {
        upload,
        received,
        size,
    } = client
        .blob_upload_progress(&identity.context(), &upload)
        .await?;
    Ok(Json(Progress {
        upload,
        received,
        size,
    }))
}

/// POST /api/v0/blobs/{upload}/commit: ends a complete upload and names its
/// value.
pub(crate) async fn commit(
    State(state): State<AppState>,
    identity: ExtractIdentity,
    headers: HeaderMap,
    Path(upload): Path<String>,
) -> crate::Result<Json<Committed>> {
    outside_a_transaction(&headers)?;
    let client = state.require_blob_uploads()?;
    let context = identity.context();
    let written = client.commit_blob_upload(&context, &upload).await?;
    Ok(Json(written.into()))
}

/// DELETE /api/v0/blobs/{upload}: forgets `upload`.
pub(crate) async fn abort(
    State(state): State<AppState>,
    identity: ExtractIdentity,
    headers: HeaderMap,
    Path(upload): Path<String>,
) -> crate::Result<StatusCode> {
    outside_a_transaction(&headers)?;
    let client = state.require_blob_uploads()?;
    client
        .abort_blob_upload(&identity.context(), &upload)
        .await?;
    Ok(StatusCode::NO_CONTENT)
}

/// A blob upload is of the node's store, never of a transaction's view.
fn outside_a_transaction(headers: &HeaderMap) -> crate::Result<()> {
    match txn_id_from_headers(headers)? {
        Some(_) => Err(HttpError::BadRequest(
            "blob uploads do not run in a transaction".into(),
        )),
        None => Ok(()),
    }
}

/// The first and last byte `headers`' `Content-Range` names, as the start
/// and the length of the part: `bytes A-B/*` or `bytes A-B/N`.
fn content_range(headers: &HeaderMap) -> crate::Result<(u64, u64)> {
    const EXPECTED: &str = "a part needs a Content-Range: bytes <first>-<last>/*";
    let refusal = || HttpError::BadRequest(EXPECTED.into());
    let value = headers
        .get(header::CONTENT_RANGE)
        .and_then(|value| value.to_str().ok())
        .ok_or_else(refusal)?;
    let range = value.strip_prefix("bytes ").ok_or_else(refusal)?;
    let (range, total) = range.split_once('/').ok_or_else(refusal)?;
    if total != "*" && total.parse::<u64>().is_err() {
        return Err(refusal());
    }
    let (first, last) = range.split_once('-').ok_or_else(refusal)?;
    let first = first.parse::<u64>().map_err(|_| refusal())?;
    let last = last.parse::<u64>().map_err(|_| refusal())?;
    let len = last
        .checked_sub(first)
        .and_then(|len| len.checked_add(1))
        .ok_or_else(refusal)?;
    Ok((first, len))
}

/// The next frame of `frames`, refused once `idle` passes without one.
pub(crate) async fn next_frame<S>(
    idle: Option<Duration>,
    frames: &mut S,
) -> crate::Result<Option<S::Item>>
where
    S: futures::Stream + Unpin,
{
    let Some(idle) = idle else {
        return Ok(frames.next().await);
    };
    nuclei::time::timeout(idle, frames.next())
        .await
        .map_err(|_| {
            HttpError::RequestTimeout(format!("blob upload sent nothing for {} s", idle.as_secs()))
        })
}

/// Writes whole chunks of `buffer` to `part`, leaving the rest.
async fn write_full_chunks(part: &mut BlobPart, buffer: &mut Vec<u8>) -> crate::Result<()> {
    while buffer.len() >= CHUNK {
        let chunk: Vec<u8> = buffer.drain(..CHUNK).collect();
        part.write(chunk).await?;
    }
    Ok(())
}

/// Writes what is left of `buffer` to `part`.
async fn flush(part: &mut BlobPart, buffer: &mut Vec<u8>) -> crate::Result<()> {
    if buffer.is_empty() {
        return Ok(());
    }
    let chunk = std::mem::take(buffer);
    part.write(chunk).await?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn with_range(value: &str) -> HeaderMap {
        let mut headers = HeaderMap::new();
        headers.insert(header::CONTENT_RANGE, value.parse().unwrap());
        headers
    }

    #[test]
    fn a_content_range_names_the_part_start_and_length() {
        assert_eq!(content_range(&with_range("bytes 0-0/*")).unwrap(), (0, 1));
        assert_eq!(content_range(&with_range("bytes 5-9/10")).unwrap(), (5, 5));
        assert_eq!(
            content_range(&with_range("bytes 524288-1048575/*")).unwrap(),
            (524288, 524288)
        );
    }

    #[test]
    fn a_content_range_that_does_not_name_a_part_is_refused() {
        let expected = "a part needs a Content-Range: bytes <first>-<last>/*";
        for headers in [
            HeaderMap::new(),
            with_range("bytes 0-0"),
            with_range("bytes 0-0/"),
            with_range("bytes 0-0/x"),
            with_range("items 0-0/*"),
            with_range("bytes 0/*"),
            with_range("bytes a-b/*"),
            with_range("bytes 5-4/*"),
            with_range("bytes 0-18446744073709551615/*"),
        ] {
            match content_range(&headers) {
                Err(HttpError::BadRequest(message)) => assert_eq!(message, expected),
                other => panic!("expected a 400, got {other:?}"),
            }
        }
    }
}
