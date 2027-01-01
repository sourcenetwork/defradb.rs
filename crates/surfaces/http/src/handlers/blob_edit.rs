//! `Blob` values changed in part (`defra.blob.upload.edit`).

use std::sync::Arc;
use std::time::Duration;

use axum::{
    body::Body,
    extract::{Path, Query, State},
    http::HeaderMap,
    Extension, Json,
};
use db::write::blob_edit::BlobEdit;
use db::BlobSeekReader;
use serde::Deserialize;

use crate::error::{pool_failure, HttpError};
use crate::handlers::blob_uploads::{next_frame, Committed, CHUNK};
use crate::handlers::txn_header::{rest_for_request, txn_id_from_headers};
use crate::identity_extractor::ExtractIdentity;
use crate::router::AppState;

/// Text, so that a bad position is refused in the API's own error shape.
#[derive(Debug, Default, Deserialize)]
pub(crate) struct EditParams {
    at: Option<String>,
    resume: Option<String>,
    version: Option<String>,
}

/// POST /api/v0/collections/{name}/document/{docID}/blob/{field}/edit
pub(crate) async fn edit_blob(
    State(state): State<AppState>,
    Extension(idle): Extension<Option<Duration>>,
    identity: ExtractIdentity,
    headers: HeaderMap,
    Path((collection, doc_id, field)): Path<(String, String, String)>,
    Query(params): Query<EditParams>,
    body: Body,
) -> crate::Result<Json<Committed>> {
    if txn_id_from_headers(&headers)?.is_some() {
        return Err(HttpError::BadRequest(
            "blob edits do not run in a transaction".into(),
        ));
    }
    let at = position(params.at.as_deref())?;
    let resume = position(params.resume.as_deref())?;
    let version = params.version.filter(|version| !version.is_empty());
    let rest = rest_for_request(&state, &identity, &headers)?;
    let client = Arc::clone(state.require_blob_uploads()?);
    let context = identity.context();
    let did = identity.did().cloned();
    let target = workers::Target::Key(query::pooled::document_key(&collection, &doc_id));
    let (reader, stream) = workers::run_on(state.pool.as_ref(), target, move || async move {
        let handle = rest
            .get_blob(
                &collection,
                &doc_id,
                &field,
                version.as_deref(),
                did.as_ref(),
            )
            .await?;
        let stream = client.write_blob(&context, &collection, &field).await?;
        Ok::<_, HttpError>((client.blob_reader(handle)?, stream))
    })
    .await
    .map_err(|error| pool_failure("blob", error))??;

    let mut edit = BlobEdit::open(BlobSeekReader::new(reader), stream, at, resume).await?;
    let mut frames = body.into_data_stream();
    let mut buffer: Vec<u8> = Vec::new();
    while let Some(frame) = next_frame(idle, &mut frames).await? {
        let bytes =
            frame.map_err(|error| HttpError::BadRequest(format!("blob edit failed: {error}")))?;
        buffer.extend_from_slice(&bytes);
        while buffer.len() >= CHUNK {
            edit.write(buffer.drain(..CHUNK).collect()).await?;
        }
    }
    if !buffer.is_empty() {
        edit.write(buffer).await?;
    }
    Ok(Json(edit.finish().await?.into()))
}

fn position(text: Option<&str>) -> crate::Result<u64> {
    text.and_then(|text| text.parse().ok()).ok_or_else(|| {
        HttpError::BadRequest("an edit needs the byte positions at and resume".into())
    })
}
