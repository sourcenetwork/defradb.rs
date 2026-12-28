//! `Blob` values read whole or by range (`defra.blob.range`).

use axum::{
    body::{Body, Bytes},
    extract::{Path, Query, State},
    http::{header, HeaderMap, HeaderValue, Method, StatusCode},
    response::{IntoResponse, Response},
    Json,
};
use db::{BlobReader, BlobSeekReader};
use defra_core::blob_range::{
    parse_range, resolve_range, unsatisfiable_message, RangeAnswer, RangeAsk,
};
use serde::Deserialize;

use crate::error::{pool_failure, HttpError};
use crate::handlers::txn_header::{rest_for_request, txn_id_from_headers};
use crate::identity_extractor::ExtractIdentity;
use crate::router::AppState;

/// How much of a value one step of the answer reads.
const STEP: u64 = 256 * 1024;

#[derive(Debug, Default, Deserialize)]
pub struct BlobParams {
    /// The commit whose value is read, instead of the document's current one.
    version: Option<String>,
}

/// GET /api/v0/collections/{name}/document/{docID}/blob/{field}
pub async fn get_blob(
    State(state): State<AppState>,
    identity: ExtractIdentity,
    method: Method,
    headers: HeaderMap,
    Path((collection, doc_id, field)): Path<(String, String, String)>,
    Query(params): Query<BlobParams>,
) -> crate::Result<Response> {
    if txn_id_from_headers(&headers)?.is_some() {
        // The reader sees committed values only.
        return Err(HttpError::BadRequest(
            "blob reads do not run in a transaction".into(),
        ));
    }
    let ask = asked_range(&headers)?;
    let rest = rest_for_request(&state, &identity, &headers)?;
    let did = identity.did().cloned();
    let version = params.version.filter(|version| !version.is_empty());
    let target = workers::Target::Key(query::pooled::document_key(&collection, &doc_id));
    let handle = workers::run_on(state.pool.as_ref(), target, move || async move {
        rest.get_blob(
            &collection,
            &doc_id,
            &field,
            version.as_deref(),
            did.as_ref(),
        )
        .await
    })
    .await
    .map_err(|error| pool_failure("blob", error))??;

    let size = handle.size;
    let (status, first, len) = match resolve_range(ask, size) {
        RangeAnswer::Whole => (StatusCode::OK, 0, size),
        RangeAnswer::Partial { first, last } => {
            (StatusCode::PARTIAL_CONTENT, first, last - first + 1)
        }
        RangeAnswer::Unsatisfiable => return Ok(unsatisfiable(ask, size)),
    };
    let reader = state.require_blob_reads()?.blob_reader(handle)?;
    let mut answer = HeaderMap::new();
    answer.insert(header::ACCEPT_RANGES, HeaderValue::from_static("bytes"));
    answer.insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("application/octet-stream"),
    );
    answer.insert(header::CONTENT_LENGTH, HeaderValue::from(len));
    // The same hash is the same bytes.
    if let Ok(tag) = HeaderValue::from_str(&format!("\"{}\"", reader.hash())) {
        answer.insert(header::ETAG, tag);
    }
    if status == StatusCode::PARTIAL_CONTENT {
        let last = first + len - 1;
        answer.insert(
            header::CONTENT_RANGE,
            content_range(&format!("bytes {first}-{last}/{size}")),
        );
    }
    if method == Method::HEAD {
        return Ok((status, answer).into_response());
    }
    let body = body_of(reader, first, len).await?;
    Ok((status, answer, body).into_response())
}

fn asked_range(headers: &HeaderMap) -> crate::Result<RangeAsk> {
    let Some(range) = headers.get(header::RANGE) else {
        return Ok(RangeAsk::Whole);
    };
    let text = range.to_str().map_err(|_| {
        let shown = String::from_utf8_lossy(range.as_bytes());
        HttpError::BadRequest(format!("invalid range header: {shown}"))
    })?;
    parse_range(text).map_err(|error| HttpError::BadRequest(error.to_string()))
}

fn unsatisfiable(ask: RangeAsk, size: u64) -> Response {
    (
        StatusCode::RANGE_NOT_SATISFIABLE,
        [(
            header::CONTENT_RANGE,
            content_range(&format!("bytes */{size}")),
        )],
        Json(serde_json::json!({ "error": unsatisfiable_message(ask, size) })),
    )
        .into_response()
}

fn content_range(text: &str) -> HeaderValue {
    HeaderValue::from_str(text).expect("a content range is digits and ASCII marks")
}

/// `len` bytes from `first`. The first step is read before the status goes out,
/// so a value nobody holds is a refusal and not a broken body. Dropping the body
/// ends what is fetched ahead of it.
async fn body_of(reader: BlobReader, first: u64, len: u64) -> crate::Result<Body> {
    let end = first + len;
    let mut reader = BlobSeekReader::new(reader).with_read_ahead_until(end);
    reader.seek(first);
    let step = |at: u64| STEP.min(end - at);
    let opening = reader.read(step(first)).await?;
    if opening.len() as u64 != step(first) {
        return Err(HttpError::Internal(short(first).to_string()));
    }
    let sent = first + opening.len() as u64;
    let rest = futures::stream::try_unfold((reader, sent), move |(mut reader, at)| async move {
        if at == end {
            return Ok(None);
        }
        let wanted = STEP.min(end - at);
        let read = reader.read(wanted).await;
        let failed = match read {
            Ok(bytes) if bytes.len() as u64 == wanted => {
                return Ok(Some((Bytes::from(bytes), (reader, at + wanted))));
            }
            Ok(_) => short(at),
            Err(error) => std::io::Error::other(error.to_string()),
        };
        tracing::warn!(at, error = %failed, "a Blob answer ended before its end");
        Err(failed)
    });
    let opening = futures::stream::once(async move { Ok(Bytes::from(opening)) });
    Ok(Body::from_stream(futures::StreamExt::chain(opening, rest)))
}

fn short(at: u64) -> std::io::Error {
    std::io::Error::other(format!("the value gave fewer bytes than it has, from {at}"))
}
