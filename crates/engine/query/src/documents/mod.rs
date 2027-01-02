//! Document writes, implemented once for every edge.
//!
//! Each write is a GraphQL mutation, so it takes the same preparation, NAC
//! and ACP checks, signing, encryption and write pipeline as any mutation.
//! The caller hands over only its request path (`run`): the in-process node,
//! the HTTP server and FFI each run the mutation with their own context, and
//! what the write means and answers is decided here.

mod error;
mod request;
mod response;
mod save_many;
mod types;

use std::future::Future;

pub use error::{Error, Result};
pub use request::string as quoted;
use serde_json::Value;
pub use types::{AddOptions, DocumentsResult, Filter};

use crate::executor::{FilterOrigin, QueryRequest, QueryResponse};

/// Take one ID per result row, preserving the positions used by both
/// mutation callers and REST pages. The caller owns and discards the rows.
pub(crate) fn take_row_ids(rows: &mut [Value], key: &str) -> Result<Vec<String>> {
    let mut ids = Vec::with_capacity(rows.len());
    for (index, row) in rows.iter_mut().enumerate() {
        let Some(Value::String(id)) = row.get_mut("_docID") else {
            return Err(Error::Request(format!(
                "{key} row {} has no string _docID",
                index + 1
            )));
        };
        ids.push(std::mem::take(id));
    }
    Ok(ids)
}

/// Add `docs` to `collection` and return their IDs in order.
///
/// Fields to encrypt go as typed mutations, as Go's collection API checks
/// them against the collection itself (`can not encrypt build-in field`,
/// `the given field does not exist`); GraphQL text would refuse them first
/// as invalid `encryptFields` argument values.
pub async fn add<R, F>(
    run: R,
    collection: &str,
    docs: &[Value],
    options: &AddOptions,
) -> crate::Result<Vec<String>>
where
    R: AddCallback<F>,
    F: Future<Output = QueryResponse>,
{
    // An empty list stays on the text path, which checks the collection exists.
    let typed = !options.encrypted_fields.is_empty()
        && !docs.is_empty()
        && docs.iter().all(|doc| doc.get("_docID").is_none());
    if typed {
        let request = QueryRequest::parsed(save_many::operation(collection, docs, options)?);
        return Ok(response::saved_doc_ids(
            run(signed(request, options)).await,
            docs.len(),
        )?);
    }
    let mutation = request::add(collection, docs, options)?;
    let request = signed(QueryRequest::new(mutation), options);
    Ok(response::doc_ids(run(request).await, "add", collection)?)
}

/// `request` carrying the write's own signing choice, which the edge keeps
/// when it gives the request the caller's context.
fn signed(mut request: QueryRequest, options: &AddOptions) -> QueryRequest {
    request.context = request
        .context
        .with_signing_override(options.enable_signing);
    request
}

/// Set the fields `patch` names on document `doc_id`.
pub async fn update<R, F>(
    run: R,
    collection: &str,
    doc_id: &str,
    patch: &Value,
) -> crate::Result<()>
where
    R: UpdateCallback<F>,
    F: Future<Output = QueryResponse>,
{
    let mutation = request::update(collection, doc_id, patch)?;
    Ok(response::one(run(mutation).await, "update", collection)?)
}

/// Go's `SaveDocument`: refuse document `doc_id` when it has been deleted,
/// else write `doc` over it when it exists, else add it; the document's ID.
/// `run` must run every request in one transaction, so the refusal and the
/// write decide on the same state (proofs/tla/DocumentSave.tla).
pub async fn save<R, F>(
    run: R,
    collection: &str,
    doc_id: Option<&str>,
    doc: &Value,
    options: &AddOptions,
) -> crate::Result<String>
where
    R: SaveCallback<F>,
    F: Future<Output = QueryResponse>,
{
    let Some(doc_id) = doc_id else {
        let ids = add(run, collection, std::slice::from_ref(doc), options).await?;
        return Ok(response::single(ids)?);
    };
    let lookup = QueryRequest::new(request::lookup(collection, doc_id)?);
    if response::deleted(run(lookup).await, collection)? {
        return Err(Error::Deleted(doc_id.to_owned()).into());
    }
    let mutation = request::save(collection, doc_id, doc, options)?;
    Ok(response::single(response::doc_ids(
        run(signed(QueryRequest::new(mutation), options)).await,
        "upsert",
        collection,
    )?)?)
}

/// Save every document of `docs` as one request, so in one transaction: one
/// that carries a `_docID` naming a stored document is updated with its other
/// fields, any other is added, and one naming a deleted document fails the
/// batch. Either all are saved or none is; their IDs, in order. The request
/// carries typed mutations, not GraphQL text, and `run` runs it on the
/// caller's request path, which gives it a mutation's preparation, NAC and
/// document ACP checks, signing and encryption.
pub async fn save_many<R, F>(
    run: R,
    collection: &str,
    docs: &[Value],
    options: &AddOptions,
) -> crate::Result<Vec<String>>
where
    R: AddCallback<F>,
    F: Future<Output = QueryResponse>,
{
    if docs.is_empty() {
        return Ok(Vec::new());
    }
    let request = QueryRequest::parsed(save_many::operation(collection, docs, options)?);
    Ok(response::saved_doc_ids(
        run(signed(request, options)).await,
        docs.len(),
    )?)
}

/// Delete document `doc_id`.
pub async fn delete<R, F>(run: R, collection: &str, doc_id: &str) -> crate::Result<()>
where
    R: UpdateCallback<F>,
    F: Future<Output = QueryResponse>,
{
    let mutation = request::delete(collection, doc_id)?;
    Ok(response::one(run(mutation).await, "delete", collection)?)
}

/// Apply `updater`, a JSON object of fields, to every document `filter`
/// matches.
pub async fn update_with_filter<R, F>(
    run: R,
    collection: &str,
    filter: &Filter,
    updater: &str,
) -> crate::Result<DocumentsResult>
where
    R: AddCallback<F>,
    F: Future<Output = QueryResponse>,
{
    let mutation = request::update_with_filter(collection, filter, updater)?;
    let request = QueryRequest::new(mutation).with_filter_origin(FilterOrigin::CollectionApi);
    Ok(response::doc_ids(run(request).await, "update", collection)?.into())
}

/// Delete every document `filter` matches.
pub async fn delete_with_filter<R, F>(
    run: R,
    collection: &str,
    filter: &Filter,
) -> crate::Result<DocumentsResult>
where
    R: AddCallback<F>,
    F: Future<Output = QueryResponse>,
{
    let mutation = request::delete_with_filter(collection, filter)?;
    let request = QueryRequest::new(mutation).with_filter_origin(FilterOrigin::CollectionApi);
    Ok(response::doc_ids(run(request).await, "delete", collection)?.into())
}

pub trait AddCallback<F>: FnOnce(QueryRequest) -> F
where
    F: Future<Output = QueryResponse>,
{
}

impl<CallbackImplementation, F> AddCallback<F> for CallbackImplementation
where
    F: Future<Output = QueryResponse>,
    CallbackImplementation: FnOnce(QueryRequest) -> F + ?Sized,
{
}

pub trait UpdateCallback<F>: FnOnce(String) -> F
where
    F: Future<Output = QueryResponse>,
{
}

impl<CallbackImplementation, F> UpdateCallback<F> for CallbackImplementation
where
    F: Future<Output = QueryResponse>,
    CallbackImplementation: FnOnce(String) -> F + ?Sized,
{
}

pub trait SaveCallback<F>: Fn(QueryRequest) -> F
where
    F: Future<Output = QueryResponse>,
{
}

impl<CallbackImplementation, F> SaveCallback<F> for CallbackImplementation
where
    F: Future<Output = QueryResponse>,
    CallbackImplementation: Fn(QueryRequest) -> F + ?Sized,
{
}

#[cfg(test)]
mod tests;
