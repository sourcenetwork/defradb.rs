//! A client-signed create: one document or an array of them, signed from
//! their precomputed graphs.

use bytes::Bytes;
use query::executor::QueryRequest;
use serde_json::Value;

use super::client::single_mutation;
use super::{ClientSigningError, SignedGraph};
use crate::block::builder::{ClientCreateBatchSignatures, ClientCreateSignatures};

/// Whether `fields` select the unaliased `_docID` a signed mutation's
/// response is checked by.
pub(super) fn valid_doc_id_selection(fields: &[query::mapper::Requestable]) -> bool {
    query::mapper::valid_unaliased_doc_id_selection(fields)
}

/// The one create `mutation` when it is an unencrypted `Add` whose response
/// selects the unaliased `_docID`, else `None`.
fn create_mutation(mutation: &query::mapper::Mutation) -> Option<()> {
    (mutation.mutation_type == query::MutationType::Add
        && mutation.encryption().is_none()
        && valid_doc_id_selection(&mutation.fields))
    .then_some(())
}

impl SignedGraph for ClientCreateSignatures {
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

    /// The caller must build the graph from the exact intended input and a
    /// locally trusted schema.
    fn response_key(&self, request: &QueryRequest) -> Option<String> {
        let mutation = single_mutation(request)?;
        create_mutation(&mutation)?;
        let [input] = mutation.create_input.as_slice() else {
            return None;
        };
        let input = serde_json::to_value(input).ok()?;
        self.matches_input(&mutation.collection_name, &input)
            .then(|| mutation.output_name())
    }
}

impl SignedGraph for ClientCreateBatchSignatures {
    fn public_key_hex(&self) -> &str {
        self.public_key_hex()
    }

    fn doc_ids(&self) -> impl Iterator<Item = &str> {
        self.doc_ids().iter().map(String::as_str)
    }

    fn is_complete(&self) -> bool {
        self.is_complete()
    }

    fn respond(&mut self, blocks: &[Bytes]) -> crate::Result<Vec<Vec<u8>>> {
        Ok(self
            .respond_checked(blocks)
            .map_err(ClientSigningError::from)?)
    }

    /// The caller must build the graphs from the exact intended inputs and a
    /// locally trusted schema.
    fn response_key(&self, request: &QueryRequest) -> Option<String> {
        let mutation = single_mutation(request)?;
        create_mutation(&mutation)?;
        let inputs = mutation
            .create_input
            .iter()
            .map(serde_json::to_value)
            .collect::<Result<Vec<Value>, _>>()
            .ok()?;
        self.matches_inputs(&mutation.collection_name, &inputs)
            .then(|| mutation.output_name())
    }
}
