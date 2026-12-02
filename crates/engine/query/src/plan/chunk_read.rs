//! The whole read check of a chunk: its parent's, then the chunk collection's own.

use super::chunk_gate::ChunkGate;
use super::chunk_parent::ChunkFields;
use crate::access_hooks::read::app_allows;
use crate::access_hooks::AppReadCheck;
use crate::error::Result;

#[derive(Clone)]
pub(crate) struct ChunkReadCheck {
    gate: ChunkGate,
    app: Option<AppReadCheck>,
}

impl ChunkReadCheck {
    pub(crate) fn new(gate: ChunkGate, app: Option<AppReadCheck>) -> Self {
        Self { gate, app }
    }

    /// For a query that shows few chunks of a parent, see [`ChunkGate::with_hash_seeks`].
    pub(crate) fn with_hash_seeks(mut self, hashes: usize) -> Self {
        self.gate = self.gate.with_hash_seeks(hashes);
        self
    }

    /// Whether the chunk `doc_id` may show. `row` holds its fields when the read carried them.
    pub(crate) async fn allows(&self, doc_id: &str, row: Option<ChunkFields>) -> Result<bool> {
        Ok(self.gate.allows(doc_id, row).await? && app_allows(self.app.as_ref(), doc_id).await?)
    }

    /// Whether a policy or an app read validator can hide chunks from the reader.
    pub(crate) fn has_rules(&self) -> bool {
        self.app.is_some() || self.gate.has_parent_rules()
    }
}
