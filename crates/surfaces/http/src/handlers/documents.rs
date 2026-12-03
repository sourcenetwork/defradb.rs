//! Document REST endpoint handlers.
//!
//! Reads go through the REST operations layer. Writes are
//! [`query::documents`], the one implementation every edge calls, run on this
//! server's request path: in the transaction the `x-defradb-tx` header names,
//! else on the request's worker. NAC and ACP are checked in the core.
//!
//! Creation returns document IDs; update and delete return empty success bodies.

use axum::extract::Query;
use axum::{
    body::Bytes,
    extract::{Path, State},
    http::{HeaderMap, StatusCode},
    Json,
};
use query::documents::{self, AddOptions, DocumentsResult, Filter};
use query::executor::QueryRequest;
use serde::Deserialize;
use serde_json::Value as JsonValue;

use crate::error::{http_error_from_backend_message, HttpError};
use crate::handlers::txn_header::rest_for_request;
use crate::identity_extractor::ExtractIdentity;
use crate::nac_guard::require_permission;
use crate::request_path::Server;
use crate::router::{AppState, NodePermission};

/// Get a single document by ID.
///
/// GET /api/v0/collections/{name}/document/{docID}
///
/// Identity is extracted from the Authorization header and used for ACP checks.
/// Protected documents require read permission.
///
/// Requires `DocumentRead` permission when NAC is enabled.
pub async fn get_document(
    State(state): State<AppState>,
    identity: ExtractIdentity,
    headers: HeaderMap,
    Path((collection, doc_id)): Path<(String, String)>,
) -> Result<Json<JsonValue>, HttpError> {
    require_permission(&state, &identity, NodePermission::DocumentRead).await?;

    let rest = rest_for_request(&state, &identity, &headers)?;

    match rest
        .get_document(&collection, &doc_id, identity.did())
        .await
    {
        Ok(Some(doc)) => Ok(Json(doc)),
        Ok(None) => Err(HttpError::NotFound(format!(
            "document not found or not authorized: {}",
            doc_id
        ))),
        Err(e) => {
            tracing::warn!(
                collection = %collection,
                doc_id = %doc_id,
                error = %e,
                "Failed to get document"
            );
            Err(e.into())
        }
    }
}

/// A document write's refusal, with Go's status for it and its text
/// unchanged. A failure whose commit decided its outcome keeps its kind's
/// status and code beside that outcome, so a full store at commit answers
/// 507 `STORAGE_FULL` with `indeterminate` (`defra.txn.commit_outcome`).
fn refused(error: documents::Error) -> HttpError {
    let message = error.to_string();
    match error {
        documents::Error::DocumentNotFound => HttpError::NotFound(message),
        documents::Error::Conflict => HttpError::TransactionConflict,
        documents::Error::UniqueViolation(_) => HttpError::UniqueViolation(message),
        documents::Error::Request(_)
        | documents::Error::SecondaryRelation(_)
        | documents::Error::CollectionNotFound => http_error_from_backend_message(message),
        documents::Error::StorageFull(_) => HttpError::StorageFull(message),
        documents::Error::Backend(_) => http_error_from_backend_message(message),
        documents::Error::AlreadyExists(_) => HttpError::DocumentAlreadyExists(message),
        documents::Error::Deleted(_) => HttpError::DocumentDeleted(message),
        documents::Error::Commit(error, outcome) => refused(*error).with_commit_outcome(outcome),
    }
}

/// A write refusal: the status its kind names, with the class its commit
/// carried when the error came from one
/// (`defra.txn.commit_outcome`).
fn write_refused(error: documents::Error) -> HttpError {
    let known_aborted = error.is_known_aborted();
    let error = refused(error);
    match known_aborted {
        true => error.write_aborted(),
        false => error,
    }
}

fn json_body(body: &Bytes) -> Result<JsonValue, HttpError> {
    serde_json::from_slice(body).map_err(|e| HttpError::BadRequest(e.to_string()))
}

/// Go's `encrypt`, `encryptFields` and `enableSigning` query parameters.
#[derive(Debug, Default, Deserialize)]
pub struct AddParams {
    #[serde(default)]
    encrypt: Option<String>,
    #[serde(default, rename = "encryptFields")]
    encrypt_fields: Option<String>,
    #[serde(default, rename = "enableSigning")]
    enable_signing: Option<String>,
    #[serde(default, rename = "asyncEmbeddings")]
    async_embeddings: Option<String>,
}

/// Go's `enableSigning` query parameter, the write's own signing choice, and
/// `asyncEmbeddings`, which defers the update's generated embeddings until
/// after it commits.
#[derive(Debug, Default, Deserialize)]
pub struct SigningParams {
    #[serde(default, rename = "enableSigning")]
    enable_signing: Option<String>,
    #[serde(default, rename = "asyncEmbeddings")]
    async_embeddings: Option<String>,
}

/// A boolean query parameter parsed as Go's `strconv.ParseBool`; absent
/// leaves the caller's surrounding choice in place.
fn signing_choice(value: Option<&str>) -> Result<Option<bool>, HttpError> {
    match value {
        None => Ok(None),
        Some("1" | "t" | "T" | "TRUE" | "true" | "True") => Ok(Some(true)),
        Some("0" | "f" | "F" | "FALSE" | "false" | "False") => Ok(Some(false)),
        Some(other) => Err(HttpError::BadRequest(format!(
            "strconv.ParseBool: parsing {other:?}: invalid syntax"
        ))),
    }
}

impl AddParams {
    fn options(&self) -> Result<AddOptions, HttpError> {
        Ok(AddOptions {
            enable_signing: signing_choice(self.enable_signing.as_deref())?,
            async_embeddings: signing_choice(self.async_embeddings.as_deref())?.unwrap_or_default(),
            encrypt_doc: self.encrypt.as_deref() == Some("true"),
            encrypted_fields: self
                .encrypt_fields
                .as_deref()
                .filter(|fields| !fields.is_empty())
                .map(|fields| fields.split(',').map(str::to_owned).collect())
                .unwrap_or_default(),
        })
    }
}

/// Add one document, or an array of them, to a collection.
///
/// POST /api/v0/collections/{name}
///
/// Returns the added document IDs in input order.
pub async fn add_document(
    State(state): State<AppState>,
    identity: ExtractIdentity,
    headers: HeaderMap,
    Path(collection): Path<String>,
    Query(params): Query<AddParams>,
    body: Bytes,
) -> Result<Json<Vec<String>>, HttpError> {
    let options = params.options().map_err(HttpError::write_aborted)?;
    let docs = match json_body(&body).map_err(HttpError::write_aborted)? {
        JsonValue::Array(docs) => docs,
        doc => vec![doc],
    };
    let server = Server::new(state, identity, &headers).map_err(HttpError::write_aborted)?;
    documents::add(|r| server.run_request(r), &collection, &docs, &options)
        .await
        .map(Json)
        .map_err(write_refused)
}

/// Update a single document.
///
/// PATCH /api/v0/collections/{name}/document/{docID}
///
/// Returns HTTP 200 with an empty body, as Go does.
pub async fn update_document(
    State(state): State<AppState>,
    identity: ExtractIdentity,
    headers: HeaderMap,
    Path((collection, doc_id)): Path<(String, String)>,
    Query(params): Query<SigningParams>,
    body: Bytes,
) -> Result<StatusCode, HttpError> {
    let enable_signing =
        signing_choice(params.enable_signing.as_deref()).map_err(HttpError::write_aborted)?;
    let async_embeddings = signing_choice(params.async_embeddings.as_deref())
        .map_err(HttpError::write_aborted)?
        .unwrap_or_default();
    let patch = json_body(&body).map_err(HttpError::write_aborted)?;
    let server = Server::new(state, identity, &headers).map_err(HttpError::write_aborted)?;
    let run = |mutation| {
        let mut request = QueryRequest::new(mutation);
        request.context = request.context.with_signing_override(enable_signing);
        server.run_request(request)
    };
    documents::update_with_embeddings(run, &collection, &doc_id, &patch, async_embeddings)
        .await
        .map(|()| StatusCode::OK)
        .map_err(write_refused)
}

/// Delete a single document.
///
/// DELETE /api/v0/collections/{name}/document/{docID}
///
/// Returns HTTP 200 with an empty body, as Go does.
pub async fn delete_document(
    State(state): State<AppState>,
    identity: ExtractIdentity,
    headers: HeaderMap,
    Path((collection, doc_id)): Path<(String, String)>,
) -> Result<StatusCode, HttpError> {
    let server = Server::new(state, identity, &headers).map_err(HttpError::write_aborted)?;
    documents::delete(|m| server.run(m), &collection, &doc_id)
        .await
        .map(|()| StatusCode::OK)
        .map_err(write_refused)
}

/// Go's `DeleteCollectionRequest` and `UpdateCollectionRequest`: the filter
/// is an object or its GraphQL source, and the updater is JSON text.
#[derive(Debug, Deserialize)]
pub struct FilteredRequest {
    #[serde(default)]
    filter: JsonValue,
    #[serde(default)]
    updater: Option<JsonValue>,
}

impl FilteredRequest {
    fn filter(&self) -> Filter {
        match &self.filter {
            JsonValue::Null => Filter::Conditions(serde_json::Map::new()),
            filter => filter.clone().into(),
        }
    }

    /// Go types the updater as a string of JSON; an object is taken as is.
    fn updater(&self) -> String {
        match &self.updater {
            Some(JsonValue::String(updater)) => updater.clone(),
            Some(updater) => updater.to_string(),
            None => String::new(),
        }
    }
}

fn filtered_request(body: &Bytes) -> Result<FilteredRequest, HttpError> {
    serde_json::from_slice(body).map_err(|e| HttpError::BadRequest(e.to_string()))
}

/// Delete every document matching a filter: Go's `DeleteDocumentsWithFilter`.
///
/// DELETE /api/v0/collections/{name}
///
/// Dropping a collection lives on `DELETE /api/v0/collections?name=...`.
pub async fn delete_documents_with_filter(
    State(state): State<AppState>,
    identity: ExtractIdentity,
    headers: HeaderMap,
    Path(collection): Path<String>,
    body: Bytes,
) -> Result<Json<DocumentsResult>, HttpError> {
    let request = filtered_request(&body).map_err(HttpError::write_aborted)?;
    let server = Server::new(state, identity, &headers).map_err(HttpError::write_aborted)?;
    documents::delete_with_filter(|r| server.run_request(r), &collection, &request.filter())
        .await
        .map(Json)
        .map_err(write_refused)
}

/// Apply an update to every document matching a filter: Go's
/// `UpdateDocumentsWithFilter`.
///
/// PATCH /api/v0/collections/{name}
pub async fn update_documents_with_filter(
    State(state): State<AppState>,
    identity: ExtractIdentity,
    headers: HeaderMap,
    Path(collection): Path<String>,
    body: Bytes,
) -> Result<Json<DocumentsResult>, HttpError> {
    let request = filtered_request(&body).map_err(HttpError::write_aborted)?;
    let server = Server::new(state, identity, &headers).map_err(HttpError::write_aborted)?;
    documents::update_with_filter(
        |r| server.run_request(r),
        &collection,
        &request.filter(),
        &request.updater(),
    )
    .await
    .map(Json)
    .map_err(write_refused)
}

#[cfg(test)]
mod tests {
    use super::{refused, signing_choice, write_refused, HttpError};
    use defra_core::CommitOutcome;
    use query::documents;

    #[test]
    fn a_document_write_a_unique_index_refused_is_a_unique_violation() {
        let message = "can not index a doc's field(s) that violates unique index. DocID: bae-1";
        match refused(documents::Error::UniqueViolation(message.into())) {
            HttpError::UniqueViolation(text) => assert_eq!(text, message),
            other => panic!("expected a unique violation, got {other:?}"),
        }
    }

    #[test]
    fn a_collision_refusal_keeps_its_type_and_text() {
        let id = "bae-e761da93-66da-577d-a503-54047c4cf3ea";
        match refused(documents::Error::AlreadyExists(id.into())) {
            HttpError::DocumentAlreadyExists(message) => assert_eq!(
                message,
                format!("a document with the given ID already exists. DocID: {id}")
            ),
            other => panic!("{other:?}"),
        }
        match refused(documents::Error::Deleted(id.into())) {
            HttpError::DocumentDeleted(message) => assert_eq!(
                message,
                format!("a document with the given ID has been deleted. DocID: {id}")
            ),
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn a_storage_failure_is_not_marked_aborted() {
        let error = write_refused(documents::Error::StorageFull("disk full".into()));
        assert!(matches!(error, HttpError::StorageFull(_)), "{error:?}");
    }

    #[test]
    fn an_unclassified_backend_failure_has_no_outcome() {
        let error = write_refused(documents::Error::Backend("commit failed".into()));
        assert!(!matches!(error, HttpError::Commit(_, _)), "{error:?}");
    }

    #[test]
    fn a_carried_outcome_decides_the_marked_class() {
        let aborted = write_refused(documents::Error::Commit(
            Box::new(documents::Error::Backend("conflict".into())),
            CommitOutcome::NotCommitted,
        ));
        assert!(
            matches!(aborted, HttpError::Commit(_, CommitOutcome::NotCommitted)),
            "{aborted:?}"
        );
        let unknown = write_refused(documents::Error::Commit(
            Box::new(documents::Error::Backend("disk failed".into())),
            CommitOutcome::Indeterminate,
        ));
        assert!(
            matches!(unknown, HttpError::Commit(_, CommitOutcome::Indeterminate)),
            "{unknown:?}"
        );
    }

    /// A full store at commit keeps its 507 and `STORAGE_FULL` beside the
    /// `indeterminate` its commit carried
    /// (`defra.txn.commit_outcome.indeterminate`).
    #[test]
    fn a_storage_full_commit_keeps_its_status_code_and_outcome() {
        let error = write_refused(documents::Error::Commit(
            Box::new(documents::Error::StorageFull(
                "injected full storage".into(),
            )),
            CommitOutcome::Indeterminate,
        ));
        let response = axum::response::IntoResponse::into_response(error);
        assert_eq!(
            response.status(),
            axum::http::StatusCode::INSUFFICIENT_STORAGE
        );
        let body = workers::block_on(async {
            axum::body::to_bytes(response.into_body(), 4096)
                .await
                .unwrap()
        })
        .unwrap();
        let body: serde_json::Value = serde_json::from_slice(&body).unwrap();
        assert_eq!(
            body["code"],
            query::executor::STORAGE_FULL_ERROR_CODE,
            "{body}"
        );
        assert_eq!(body["outcome"], "indeterminate", "{body}");
        assert_eq!(body["error"], "injected full storage", "{body}");
    }

    #[test]
    fn enable_signing_parses_as_go_parse_bool() {
        for yes in ["1", "t", "T", "TRUE", "true", "True"] {
            assert_eq!(signing_choice(Some(yes)).unwrap(), Some(true), "{yes}");
        }
        for no in ["0", "f", "F", "FALSE", "false", "False"] {
            assert_eq!(signing_choice(Some(no)).unwrap(), Some(false), "{no}");
        }
        assert_eq!(signing_choice(None).unwrap(), None);
    }

    #[test]
    fn enable_signing_refuses_what_go_parse_bool_refuses() {
        for bad in ["", "nope", "yes", "tRUE", "2"] {
            match signing_choice(Some(bad)) {
                Err(HttpError::BadRequest(message)) => {
                    assert!(message.contains("invalid syntax"), "{message}")
                }
                other => panic!("{bad:?} gave {other:?}"),
            }
        }
    }
}
