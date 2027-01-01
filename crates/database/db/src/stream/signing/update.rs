//! A client-signed update of one document, signed from its precomputed graph.

use bytes::Bytes;
use query::executor::{QueryRequest, QueryResponse};
use schema::CollectionVersion;
use serde_json::Value;

use super::client::single_mutation;
use super::create::valid_doc_id_selection;
use super::{ClientSigningError, SignedGraph};
use crate::block::builder::{
    ClientUpdateError, ClientUpdateSignatures, ClientUpdateSnapshot, CLIENT_SIGNING,
};

/// Query the complete ACP-filtered history needed for a client-verified snapshot.
pub fn history_request(doc_id: &str) -> QueryRequest {
    QueryRequest::new("query($docID: [ID!]!) { _commits(docID: $docID) { cid docID fieldName fields height delta collectionVersionId links { cid fieldName } heads { cid } signature { type identity value } } }")
        .with_variables(serde_json::json!({"docID": [doc_id]}))
}

/// Validate the complete history in a GraphQL response of a document of
/// `schema`, the client's locally trusted definition.
pub fn snapshot_from_response(
    schema: &CollectionVersion,
    doc_id: &str,
    response: &QueryResponse,
) -> crate::Result<ClientUpdateSnapshot> {
    Ok(history_snapshot(schema, doc_id, response)?)
}

/// [`snapshot_from_response`], failing with the history's reason.
fn history_snapshot(
    schema: &CollectionVersion,
    doc_id: &str,
    response: &QueryResponse,
) -> Result<ClientUpdateSnapshot, ClientUpdateError> {
    schema.require_history(CLIENT_SIGNING)?;
    if !response.errors.is_empty() {
        return Err(ClientUpdateError::HistoryRead);
    }
    let rows = response
        .data
        .as_ref()
        .and_then(|data| data.get("_commits"))
        .and_then(Value::as_array)
        .ok_or(ClientUpdateError::InvalidSnapshot)?;
    ClientUpdateSnapshot::from_commits_checked(doc_id, rows)
}

/// Identify an unconditional DocID update or a conditional update whose
/// top-level `_docID` equality restricts its complete filter to one document.
pub fn single_document_target(mutation: &query::mapper::Mutation) -> Option<&str> {
    query::mapper::single_document_mutation_target(mutation, false)
}

impl SignedGraph for ClientUpdateSignatures {
    fn public_key_hex(&self) -> &str {
        self.public_key_hex()
    }

    fn doc_ids(&self) -> impl Iterator<Item = &str> {
        std::iter::once(self.doc_id())
    }

    fn is_complete(&self) -> bool {
        self.is_complete()
    }

    fn respond(&mut self, blocks: &[Bytes]) -> crate::Result<Vec<Vec<u8>>> {
        Ok(self
            .respond_checked(blocks)
            .map_err(ClientSigningError::from)?)
    }

    fn response_key(&self, request: &QueryRequest) -> Option<String> {
        let mutation = single_mutation(request)?;
        if mutation.mutation_type != query::MutationType::Update
            || mutation.encryption().is_some()
            || single_document_target(&mutation) != Some(self.doc_id())
            || !valid_doc_id_selection(&mutation.fields)
        {
            return None;
        }
        let input = serde_json::to_value(&mutation.update_input).ok()?;
        self.matches_input(&mutation.collection_name, self.doc_id(), &input)
            .then(|| mutation.output_name())
    }
}

#[cfg(test)]
#[path = "../../../tests/stream/signing_update.rs"]
mod tests;
