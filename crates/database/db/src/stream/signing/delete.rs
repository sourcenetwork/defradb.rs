//! A client-signed delete of one document, signed from its precomputed graph.

use bytes::Bytes;
use query::executor::QueryRequest;

use super::client::single_mutation;
use super::create::valid_doc_id_selection;
use super::{ClientSigningError, SignedGraph};
use crate::block::builder::ClientDeleteSignatures;

/// DeleteNode does not retain extra filter predicates after resolving IDs.
pub fn single_document_target(mutation: &query::mapper::Mutation) -> Option<&str> {
    query::mapper::single_document_mutation_target(mutation, true)
}

impl SignedGraph for ClientDeleteSignatures {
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
        if mutation.mutation_type != query::MutationType::Delete
            || mutation.encryption().is_some()
            || single_document_target(&mutation) != Some(self.doc_id())
            || !valid_doc_id_selection(&mutation.fields)
            || !self.matches_target(&mutation.collection_name, self.doc_id())
        {
            return None;
        }
        Some(mutation.output_name())
    }
}

#[cfg(test)]
#[path = "../../../tests/stream/signing_delete.rs"]
mod tests;
