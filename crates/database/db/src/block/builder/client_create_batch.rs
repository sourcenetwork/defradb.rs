use rapidhash::RapidHashMap;
use serde_json::Value;

use super::{ClientCreateError, ClientCreateSignatures};

struct ApprovedBlock {
    signature: Vec<u8>,
    dependencies: Vec<Vec<u8>>,
}

/// The approved graphs of an array create, retained in input order.
pub struct ClientCreateBatchSignatures {
    documents: Vec<ClientCreateSignatures>,
    doc_ids: Vec<String>,
    remaining: RapidHashMap<Vec<u8>, ApprovedBlock>,
}

impl ClientCreateBatchSignatures {
    /// Build the graphs from the caller's trusted schema and exact intended inputs.
    pub fn from_inputs(
        crdts: &crdt::Crdts,
        schema: &schema::CollectionVersion,
        inputs: &[Value],
        signer: &defra_core::signing::SigningConfig,
    ) -> crate::Result<Self> {
        if inputs.is_empty() {
            return Err(ClientCreateError::UnsupportedDocument.into());
        }
        let mut documents = Vec::with_capacity(inputs.len());
        let mut doc_ids = Vec::with_capacity(inputs.len());
        let mut remaining = RapidHashMap::default();
        for input in inputs {
            let graph = ClientCreateSignatures::from_input_checked(crdts, schema, input, signer)?;
            let evidence = graph.evidence();
            for (block, signature) in evidence.child_blocks.iter().zip(evidence.child_signatures) {
                remaining.entry(block.clone()).or_insert(ApprovedBlock {
                    signature,
                    dependencies: Vec::new(),
                });
            }
            remaining.insert(
                evidence.composite_block,
                ApprovedBlock {
                    signature: evidence.composite_signature,
                    dependencies: evidence.child_blocks,
                },
            );
            doc_ids.push(evidence.doc_id);
            documents.push(graph);
        }
        Ok(Self {
            documents,
            doc_ids,
            remaining,
        })
    }

    pub fn public_key_hex(&self) -> &str {
        self.documents[0].public_key_hex()
    }

    pub fn doc_ids(&self) -> &[String] {
        &self.doc_ids
    }

    pub fn matches_inputs(&self, collection: &str, inputs: &[Value]) -> bool {
        inputs.len() == self.documents.len()
            && self
                .documents
                .iter()
                .zip(inputs)
                .all(|(graph, input)| graph.matches_input(collection, input))
    }

    pub fn is_complete(&self) -> bool {
        self.remaining.is_empty()
    }

    /// Approve a chunk atomically. A composite's fields must have been
    /// signed in earlier chunks, and each block can be signed only once.
    pub fn respond(&mut self, wave: &[Vec<u8>]) -> crate::Result<Vec<Vec<u8>>> {
        self.respond_checked(wave).map_err(crate::Error::from)
    }

    pub(crate) fn respond_checked<B>(
        &mut self,
        wave: &[B],
    ) -> Result<Vec<Vec<u8>>, ClientCreateError>
    where
        B: AsRef<[u8]>,
    {
        if wave.is_empty() {
            return Err(ClientCreateError::UnexpectedWave);
        }
        let mut seen = rapidhash::RapidHashSet::default();
        for block in wave {
            let block = block.as_ref();
            let approved = self
                .remaining
                .get(block)
                .ok_or(ClientCreateError::UnexpectedWave)?;
            if !seen.insert(block)
                || approved
                    .dependencies
                    .iter()
                    .any(|field| self.remaining.contains_key(field))
            {
                return Err(ClientCreateError::UnexpectedWave);
            }
        }
        Ok(wave
            .iter()
            .map(|block| {
                self.remaining
                    .remove(block.as_ref())
                    .expect("every block in the wave was approved")
                    .signature
            })
            .collect())
    }
}
