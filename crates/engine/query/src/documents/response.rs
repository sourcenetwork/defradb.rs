use super::{Error, Result};
use serde_json::Value;

use crate::executor::{
    QueryResponse, DELEGATION_OUTSIDE_WINDOW_ERROR_CODE, DOCUMENT_ALREADY_EXISTS_ERROR_CODE,
    DOCUMENT_DELETED_ERROR_CODE, PERMISSION_DENIED_ERROR_CODE, SECONDARY_RELATION_ERROR_CODE,
    STORAGE_FULL_ERROR_CODE, TXN_CONFLICT_ERROR_CODE, TXN_RETRY_EXHAUSTED_ERROR_CODE,
    UNIQUE_CONSTRAINT_VIOLATION_ERROR_CODE, UNKNOWN_MUTATION_COLLECTION_ERROR_CODE,
    WRITE_AUTHORITY_UNAVAILABLE_ERROR_CODE,
};

/// The `_docID` of each document mutation `op` on `collection` returned, or
/// the request's first error with its text unchanged.
pub(super) fn doc_ids(response: QueryResponse, op: &str, collection: &str) -> Result<Vec<String>> {
    refused(&response)?;
    let key = format!("{op}_{collection}");
    let docs = response
        .data
        .as_ref()
        .and_then(|data| data.get(&key))
        .and_then(Value::as_array)
        .ok_or_else(|| Error::Request(format!("{key} returned no documents")))?;
    Ok(docs
        .iter()
        .filter_map(|doc| doc.get("_docID").and_then(Value::as_str))
        .map(str::to_owned)
        .collect())
}

/// Success when the mutation touched its one document; Go's not-found error
/// when the document does not exist or the caller may not see it.
pub(super) fn one(response: QueryResponse, op: &str, collection: &str) -> Result<()> {
    match doc_ids(response, op, collection)?.is_empty() {
        true => Err(Error::DocumentNotFound),
        false => Ok(()),
    }
}

/// Whether the document a [`super::request::lookup`] asked for is deleted.
pub(super) fn deleted(response: QueryResponse, collection: &str) -> Result<bool> {
    refused(&response)?;
    Ok(response
        .data
        .as_ref()
        .and_then(|data| data.get(collection))
        .and_then(Value::as_array)
        .is_some_and(|docs| {
            docs.iter()
                .any(|doc| doc.get("_deleted") == Some(&Value::Bool(true)))
        }))
}

/// The request's first error, with its text unchanged.
fn refused(response: &QueryResponse) -> Result<()> {
    match response.errors.first() {
        None => Ok(()),
        // A commit decided the write's class where it answered: that wins
        // over the variant's own mapping, so a commit failure is classified
        // once (`defra.txn.commit_outcome`).
        Some(error)
            if error
                .extensions
                .as_ref()
                .and_then(|extensions| extensions.outcome)
                .is_some() =>
        {
            Err(match error.code() {
                Some(UNIQUE_CONSTRAINT_VIOLATION_ERROR_CODE) => {
                    Error::UniqueViolation(error.message.clone())
                }
                Some(DOCUMENT_ALREADY_EXISTS_ERROR_CODE) => {
                    Error::AlreadyExists(named_doc_id(&error.message))
                }
                Some(DOCUMENT_DELETED_ERROR_CODE) => Error::Deleted(named_doc_id(&error.message)),
                _ => match error
                    .extensions
                    .as_ref()
                    .and_then(|extensions| extensions.outcome)
                    .and_then(crate::txn::WriteOutcome::to_commit_outcome)
                {
                    Some(defra_core::CommitOutcome::Indeterminate) => {
                        Error::Indeterminate(error.message.clone())
                    }
                    _ => Error::Aborted(error.message.clone()),
                },
            })
        }
        Some(error) => Err(match error.code() {
            Some(TXN_CONFLICT_ERROR_CODE) => Error::Conflict,
            Some(UNIQUE_CONSTRAINT_VIOLATION_ERROR_CODE) => {
                Error::UniqueViolation(error.message.clone())
            }
            Some(SECONDARY_RELATION_ERROR_CODE) => {
                Error::SecondaryRelation(quoted_field(&error.message))
            }
            Some(UNKNOWN_MUTATION_COLLECTION_ERROR_CODE) => Error::CollectionNotFound,
            Some(DOCUMENT_ALREADY_EXISTS_ERROR_CODE) => {
                Error::AlreadyExists(named_doc_id(&error.message))
            }
            Some(DOCUMENT_DELETED_ERROR_CODE) => Error::Deleted(named_doc_id(&error.message)),
            Some(STORAGE_FULL_ERROR_CODE) => Error::StorageFull(error.message.clone()),
            Some(
                TXN_RETRY_EXHAUSTED_ERROR_CODE
                | PERMISSION_DENIED_ERROR_CODE
                | DELEGATION_OUTSIDE_WINDOW_ERROR_CODE
                | WRITE_AUTHORITY_UNAVAILABLE_ERROR_CODE,
            ) => Error::Request(error.message.clone()),
            Some(_) => Error::Backend(error.message.clone()),
            None if error.is_invalid_request() => Error::Request(error.message.clone()),
            None => Error::Backend(error.message.clone()),
        }),
    }
}

pub(super) fn single(ids: Vec<String>) -> Result<String> {
    ids.into_iter().next().ok_or(Error::DocumentNotFound)
}

/// The `_docID` each of `count` aliased fields `s0`, `s1`, … saved, in
/// order, or the request's first error with its text unchanged.
pub(super) fn saved_doc_ids(response: QueryResponse, count: usize) -> Result<Vec<String>> {
    refused(&response)?;
    (0..count)
        .map(|index| {
            response
                .data
                .as_ref()
                .and_then(|data| data.get(super::save_many::alias(index)))
                .and_then(Value::as_array)
                .and_then(|docs| docs.first())
                .and_then(|doc| doc.get("_docID"))
                .and_then(Value::as_str)
                .map(str::to_owned)
                .ok_or(Error::DocumentNotFound)
        })
        .collect()
}

/// The ID a collision refusal names after `DocID: `, so the typed error
/// prints the same text.
fn named_doc_id(message: &str) -> String {
    message
        .rsplit_once("DocID: ")
        .map(|(_, id)| id.to_owned())
        .unwrap_or_default()
}

/// The field a GraphQL input error names in `In field "<name>"`.
fn quoted_field(message: &str) -> String {
    message
        .split_once("In field \"")
        .and_then(|(_, rest)| rest.split_once('"'))
        .map(|(field, _)| field.to_owned())
        .unwrap_or_default()
}
