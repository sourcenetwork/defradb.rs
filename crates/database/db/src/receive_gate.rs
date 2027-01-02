//! The database's side of the receive gate, asked about a pushed document
//! before its blocks are fetched or stored. A node in Vera mode refuses an
//! unsigned document of a collection under a policy on its head alone
//! (`merge::unsigned`). The replication filter is asked on whatever blocks
//! are at hand; a field the gate cannot read is left out of what the filter
//! sees. The merge asks both again as the backstop (`replication_filter`).

use std::sync::Arc;

use defra_core::block::CrdtDelta;
use defra_core::Block;
use p2p::error::Error as P2PError;
use p2p::sync::receive_gate::{ArrivalRefusal, GateBlocks, ReceiveGate};

use crate::merge::unsigned::refuses_unsigned;
use crate::replication_filter::{add_field_values, FieldValues};

/// Asks a database about pushed documents: its replication filter, and in
/// Vera mode whether an unsigned document may enter its collection.
pub struct DbReceiveGate {
    db: Arc<crate::database::DB>,
    signed_only: bool,
}

impl DbReceiveGate {
    /// A gate for `db`. It always enforces local-only collections. In Vera
    /// mode it also refuses unsigned documents under a policy, and a
    /// configured replication filter adds its document decision.
    pub fn new(db: Arc<crate::database::DB>, signed_only: bool) -> Self {
        Self { db, signed_only }
    }

    async fn version_is_local(&self, version_id: &str) -> p2p::error::Result<bool> {
        self.db
            .get_collection_by_version_id_full(version_id)
            .await
            .map(|collection| collection.is_some_and(|collection| collection.schema().is_local))
            .map_err(|error| P2PError::ReceiveGateUnavailable(error.to_string()))
    }

    async fn block_targets_local_collection(&self, block: &Block) -> p2p::error::Result<bool> {
        if matches!(
            &block.delta,
            CrdtDelta::CollectionDefinition(payload) if payload.is_local
        ) {
            return Ok(true);
        }
        if let Some(version_id) = block.delta.collection_version_id() {
            if self.version_is_local(version_id).await? {
                return Ok(true);
            }
        }
        if matches!(&block.delta, CrdtDelta::CollectionDefinition(_)) {
            if let Some(heads) = &block.heads {
                for head in heads {
                    if self.version_is_local(&head.to_string()).await? {
                        return Ok(true);
                    }
                }
            }
        }
        Ok(false)
    }
}

#[cfg_attr(not(target_arch = "wasm32"), async_trait::async_trait)]
#[cfg_attr(target_arch = "wasm32", async_trait::async_trait(?Send))]
impl ReceiveGate for DbReceiveGate {
    async fn allows(
        &self,
        collection_id: &str,
        doc_id: &str,
        head: &[u8],
        blocks: &dyn GateBlocks,
    ) -> p2p::error::Result<bool> {
        if let Ok(head) = Block::from_dag_cbor(head) {
            if self.block_targets_local_collection(&head).await? {
                return Ok(false);
            }
        }
        let collection = match self.db.find_collection_by_id(collection_id) {
            Ok(Some(collection)) => collection,
            Ok(None) => {
                return self
                    .db
                    .is_local_collection(collection_id)
                    .await
                    .map(|local| !local)
                    .map_err(|error| P2PError::ReceiveGateUnavailable(error.to_string()));
            }
            Err(error) => return Err(P2PError::ReceiveGateUnavailable(error.to_string())),
        };
        if collection.schema().is_local {
            return Ok(false);
        }
        let Some(filter) = self.db.options().replication_filter.as_ref() else {
            return Ok(true);
        };
        // A branchable collection's head commits many documents at once.
        if collection.schema().is_branchable {
            return Ok(true);
        }
        let Ok(head) = Block::from_dag_cbor(head) else {
            return Ok(true);
        };
        if !matches!(head.delta, CrdtDelta::Composite(_)) {
            return Ok(true);
        }
        let mut fields = FieldValues::default();
        for link in head.links.iter().flatten() {
            if let Some(Ok(block)) = blocks
                .block(&link.link)
                .await
                .map(|data| Block::from_dag_cbor(&data))
            {
                add_field_values(&mut fields, &block);
            }
        }
        Ok(filter.allow_replication(collection_id, collection.name(), doc_id, &fields))
    }

    async fn refusal(
        &self,
        collection_id: &str,
        _doc_id: &str,
        head: &[u8],
    ) -> Option<ArrivalRefusal> {
        if !self.signed_only {
            return None;
        }
        let collection = self.db.find_collection_by_id(collection_id).ok()??;
        let head = Block::from_dag_cbor(head).ok()?;
        refuses_unsigned(self.signed_only, collection.schema(), &head)
            .then_some(ArrivalRefusal::UnsignedUnderPolicy)
    }
}
