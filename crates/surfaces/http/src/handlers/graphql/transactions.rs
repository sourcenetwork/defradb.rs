//! Transaction endpoint handlers.
//!
//! # NAC Permission Model
//!
//! Transactions belong to the identity that opened them. The registry rejects
//! access or finalization by another caller. Node permissions are enforced on
//! each operation within the transaction.

use axum::{
    extract::{Path, Query, State},
    http::StatusCode,
    response::{IntoResponse, Response},
    Json,
};
use query::txn::WriteOutcome;
use query::{CommitOutcome, TransactionError};
use serde::{Deserialize, Serialize};

use crate::error::HttpError;
use crate::request_scope::CallerContext;
use crate::router::AppState;

/// Query parameters for beginning a transaction (Go-compatible).
#[derive(Debug, Clone, Deserialize, Default)]
pub struct TxBeginQuery {
    /// Whether to create a read-only transaction.
    #[serde(default)]
    pub read_only: bool,
}

/// Response from beginning a transaction (Go-compatible).
/// Uses Go's numeric `id`; the start token is packed into its high bits and
/// the owner route into its low bits.
#[derive(Debug, Clone, Serialize)]
pub struct TxBeginResponse {
    /// Transaction ID as a numeric wire ID.
    pub id: u64,
}

/// Path parameter for transaction operations.
#[derive(Debug, Clone, Deserialize)]
pub struct TxPathParam {
    pub id: String,
}

/// Begin a new transaction (Go-compatible).
///
/// POST /api/v0/tx?read_only=true
///
/// Go DefraDB uses query parameter `read_only` (not request body).
/// Returns `{"id": uint64}` to match Go's `CreateTxResponse`.
///
/// The registry enforces caller ownership; node permissions are checked per operation.
pub async fn tx_begin(
    State(state): State<AppState>,
    CallerContext(context): CallerContext,
    Query(query): Query<TxBeginQuery>,
) -> Result<impl IntoResponse, HttpError> {
    Ok(
        match state.executor.begin_txn_as(&context, query.read_only).await {
            Ok(handle) => {
                let id = handle.to_string();
                tracing::info!(
                    txn_id = id,
                    readonly = query.read_only,
                    "Transaction started"
                );
                let id = id
                    .parse()
                    .map_err(|_| HttpError::BadRequest("invalid transaction id".to_string()))?;
                (StatusCode::OK, Json(TxBeginResponse { id })).into_response()
            }
            Err(e) => {
                tracing::error!(error = %e, "Failed to begin transaction");
                HttpError::from(e).into_response()
            }
        },
    )
}

/// Commit a transaction (Go-compatible).
///
/// POST /api/v0/tx/{id}
///
/// Go DefraDB uses path parameter for transaction ID and returns empty body on success.
///
/// The registry enforces caller ownership; node permissions are checked per operation.
pub async fn tx_commit(
    State(state): State<AppState>,
    CallerContext(context): CallerContext,
    Path(params): Path<TxPathParam>,
) -> Result<impl IntoResponse, HttpError> {
    if params.id.parse::<defra_core::TxnId>().is_err() {
        return Ok(with_commit_outcome(
            HttpError::BadRequest("invalid transaction id".into()).into_response(),
            CommitOutcome::NotCommitted,
        ));
    }
    let handle = query::TransactionHandle::new(params.id);

    match state.executor.commit_txn_as(&context, &handle).await {
        Ok(()) => {
            tracing::info!(txn_id = %handle, "Transaction committed");
            // Go returns 200 OK with empty body
            Ok(with_commit_outcome(
                StatusCode::OK.into_response(),
                CommitOutcome::Committed,
            ))
        }
        Err(e) => {
            tracing::error!(txn_id = %handle, error = %e, "Failed to commit transaction");
            Ok(commit_error_response(e))
        }
    }
}

/// A typed registry conflict is decided before the storage commit record.
/// Text-classified conflicts do not carry this receipt.
fn commit_error_response(error: TransactionError) -> Response {
    let outcome = error.commit_outcome();
    let response = if commit_has_abort_receipt(Some(&error)) {
        #[derive(Serialize)]
        struct ConfirmedConflict {
            error: &'static str,
            outcome: WriteOutcome,
        }
        (
            StatusCode::CONFLICT,
            Json(ConfirmedConflict {
                error: query::executor::TXN_CONFLICT_MESSAGE,
                outcome: WriteOutcome::TransactionConflictAborted,
            }),
        )
            .into_response()
    } else {
        HttpError::from(error).into_response()
    };
    with_commit_outcome(response, outcome)
}

pub(crate) fn with_commit_outcome(mut response: Response, outcome: CommitOutcome) -> Response {
    response.headers_mut().insert(
        "x-defradb-commit-outcome",
        axum::http::HeaderValue::from_static(outcome.as_str()),
    );
    response
}

fn commit_has_abort_receipt(error: Option<&TransactionError>) -> bool {
    matches!(error, Some(TransactionError::Conflict(_)))
}

/// Discard/rollback a transaction (Go-compatible).
///
/// DELETE /api/v0/tx/{id}
///
/// Go DefraDB uses DELETE method with path parameter for transaction ID.
/// Returns empty body on success.
///
/// The registry enforces caller ownership; node permissions are checked per operation.
pub async fn tx_discard(
    State(state): State<AppState>,
    CallerContext(context): CallerContext,
    Path(params): Path<TxPathParam>,
) -> Result<impl IntoResponse, HttpError> {
    let _txn_id: defra_core::TxnId = params
        .id
        .parse()
        .map_err(|_| HttpError::BadRequest("invalid transaction id".to_string()))?;
    let handle = query::TransactionHandle::new(params.id);

    match state.executor.discard_txn_as(&context, &handle).await {
        Ok(()) => {
            tracing::info!(txn_id = %handle, "Transaction discarded");
            // Go returns 200 OK with empty body
            Ok(StatusCode::OK.into_response())
        }
        Err(e) => {
            tracing::error!(txn_id = %handle, error = %e, "Failed to discard transaction");
            Ok(HttpError::from(e).into_response())
        }
    }
}

/// Query a transaction's outcome (Rust-native).
///
/// GET /api/v0/tx/{id}
///
/// Only the caller that owns the transaction gets a state. Every other caller
/// gets the same unknown answer as an ID that names nothing, so the route does
/// not disclose another client's transaction.
pub async fn tx_outcome(
    State(state): State<AppState>,
    CallerContext(context): CallerContext,
    Path(params): Path<TxPathParam>,
) -> Result<impl IntoResponse, HttpError> {
    let _txn_id: defra_core::TxnId = params
        .id
        .parse()
        .map_err(|_| HttpError::BadRequest("invalid transaction id".to_string()))?;
    let handle = query::TransactionHandle::new(params.id);

    match state.executor.txn_outcome_as(&context, &handle).await {
        Ok(outcome) => Ok((
            StatusCode::OK,
            Json(TxOutcomeResponse {
                outcome: outcome.as_str(),
            }),
        )
            .into_response()),
        Err(TransactionError::NotFound(_)) => Ok((
            StatusCode::OK,
            Json(TxOutcomeResponse {
                outcome: WriteOutcome::Unknown.as_str(),
            }),
        )
            .into_response()),
        Err(error) => Err(HttpError::from(error)),
    }
}

#[derive(Debug, Clone, Serialize)]
struct TxOutcomeResponse {
    outcome: &'static str,
}

#[cfg(test)]
#[path = "../../../tests/unit/graphql_commit_receipt.rs"]
mod commit_receipt_tests;
