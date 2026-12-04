//! A client-signed create: one document, signed from its precomputed graph.

use bytes::Bytes;
use query::executor::QueryRequest;

use super::client::single_mutation;
use super::{ClientSigningError, SignedGraph};
use crate::block::builder::ClientCreateSignatures;

/// Whether `fields` select the unaliased `_docID` a signed mutation's
/// response is checked by.
pub(super) fn valid_doc_id_selection(fields: &[query::mapper::Requestable]) -> bool {
    query::mapper::valid_unaliased_doc_id_selection(fields)
}

impl SignedGraph for ClientCreateSignatures {
    fn public_key_hex(&self) -> &str {
        self.public_key_hex()
    }

    fn doc_id(&self) -> &str {
        self.doc_id()
    }

    fn is_complete(&self) -> bool {
        self.is_complete()
    }

    fn respond(&mut self, blocks: &[Bytes]) -> Result<Vec<Vec<u8>>, ClientSigningError> {
        Ok(self.respond(blocks)?)
    }

    /// The caller must build the graph from the exact intended input and a
    /// locally trusted schema.
    fn response_key(&self, request: &QueryRequest) -> Option<String> {
        let mutation = single_mutation(request)?;
        if mutation.mutation_type != query::MutationType::Add
            || mutation.create_input.len() != 1
            || mutation.encryption().is_some()
            || !valid_doc_id_selection(&mutation.fields)
        {
            return None;
        }
        let input = serde_json::to_value(&mutation.create_input[0]).ok()?;
        self.matches_input(&mutation.collection_name, &input)
            .then(|| mutation.output_name())
    }
}
