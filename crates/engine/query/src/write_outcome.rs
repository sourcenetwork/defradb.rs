//! Whether a GraphQL request may write, and what its errors say about the
//! commit, the same on every surface that serves requests.

use crate::executor::{
    QueryResponse, QueryResponseErrorExtensions, DELEGATION_OUTSIDE_WINDOW_ERROR_CODE,
    DOCUMENT_ALREADY_EXISTS_ERROR_CODE, DOCUMENT_DELETED_ERROR_CODE, PERMISSION_DENIED_ERROR_CODE,
    SECONDARY_RELATION_ERROR_CODE, STORAGE_FULL_ERROR_CODE, TXN_CONFLICT_ERROR_CODE,
    TXN_RETRY_EXHAUSTED_ERROR_CODE, UNIQUE_CONSTRAINT_VIOLATION_ERROR_CODE,
    UNKNOWN_MUTATION_COLLECTION_ERROR_CODE, WRITE_AUTHORITY_UNAVAILABLE_ERROR_CODE,
};
use crate::query_parse::selected_operation_is_mutation;
use crate::txn::WriteOutcome;

/// Whether the operation a GraphQL request selects is a mutation, which may
/// commit; a malformed one that starts as a mutation counts as one. A
/// document holding several operations runs the one `operation_name` names.
pub fn graphql_is_write(query: &str, operation_name: Option<&str>) -> bool {
    selected_operation_is_mutation(query, operation_name)
        .unwrap_or_else(|| query.trim_start().starts_with("mutation"))
}

/// Gives each error of a write the outcome its code decides, where the engine
/// decided none.
pub fn mark_write_error_outcome(response: &mut QueryResponse, is_write: bool) {
    if !is_write {
        return;
    }
    for error in &mut response.errors {
        // An outcome the engine already decided wins over the code's default:
        // a latched refusal keeps `STORAGE_FULL` and reports `aborted`, since
        // it applies nothing (`defra.txn.commit_outcome.not_committed`).
        if error.has_commit_outcome() {
            continue;
        }
        let outcome = match error.code() {
            Some(
                TXN_CONFLICT_ERROR_CODE
                | TXN_RETRY_EXHAUSTED_ERROR_CODE
                | PERMISSION_DENIED_ERROR_CODE
                | DELEGATION_OUTSIDE_WINDOW_ERROR_CODE
                | WRITE_AUTHORITY_UNAVAILABLE_ERROR_CODE
                | SECONDARY_RELATION_ERROR_CODE
                | UNKNOWN_MUTATION_COLLECTION_ERROR_CODE
                | DOCUMENT_ALREADY_EXISTS_ERROR_CODE
                | DOCUMENT_DELETED_ERROR_CODE
                | UNIQUE_CONSTRAINT_VIOLATION_ERROR_CODE,
            ) => Some(WriteOutcome::Aborted),
            Some(STORAGE_FULL_ERROR_CODE) => Some(WriteOutcome::Indeterminate),
            Some(_) => None,
            None if error.is_invalid_request() => Some(WriteOutcome::Aborted),
            None => None,
        };
        let Some(outcome) = outcome else {
            continue;
        };
        let extensions = error.extensions.take().unwrap_or_default();
        error.extensions = Some(QueryResponseErrorExtensions {
            outcome: Some(outcome),
            ..extensions
        });
    }
}
