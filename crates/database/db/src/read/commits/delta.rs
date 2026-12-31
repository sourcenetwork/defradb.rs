//! Helper methods for extracting data from CRDT deltas.

use cid::Cid;
use defra_core::block::{CrdtDelta, DocumentStatus};
use serde_json::Value as JsonValue;

use crate::txn::DbTxn;

use super::CommitsFetcher;

impl CommitsFetcher {
    /// The `status` a commit shows: a document composite's `ACTIVE` or
    /// `DELETED`, and `null` for every other block, which carries no
    /// document status.
    pub(super) fn get_status(&self, delta: &CrdtDelta) -> Option<&'static str> {
        match delta {
            CrdtDelta::Composite(payload) => {
                DocumentStatus::from_u8(payload.status).map(DocumentStatus::commit_status_name)
            }
            _ => None,
        }
    }

    /// Get field name from delta
    pub(super) fn get_field_name(&self, delta: &CrdtDelta) -> Option<String> {
        if let Some(field) = delta.field() {
            return Some(field.field_name.to_owned());
        }
        match delta {
            CrdtDelta::Composite(_) => Some("_C".to_string()),
            CrdtDelta::Immutable(_) => Some(defra_core::block::IMMUTABLE_LINK_NAME.to_string()),
            CrdtDelta::Collection(_) => None,
            CrdtDelta::CollectionSet(_) => None,
            CrdtDelta::FieldDefinition(_) => None,
            CrdtDelta::CollectionDefinition(_) => None,
            _ => None,
        }
    }

    /// Resolve every DocID owning a block. Field blocks can be shared by
    /// multiple documents now that their payloads no longer embed identity.
    pub(super) async fn get_doc_ids(
        &self,
        txn: &DbTxn,
        cid: &Cid,
        block: &defra_core::Block,
    ) -> crate::Result<Option<Vec<String>>> {
        let systemstore = txn.systemstore()?;
        crate::docid::map::resolve_block_doc_ids(&systemstore, cid, block).await
    }

    pub(super) async fn canonical_doc_id(
        &self,
        txn: &DbTxn,
        doc_id: &str,
    ) -> crate::Result<String> {
        let systemstore = txn.systemstore()?;
        let Some(doc_ref) = crate::docid::map::get_doc_ref(&systemstore, doc_id).await? else {
            return Ok(doc_id.to_string());
        };
        crate::docid::map::get_doc_id(&systemstore, doc_ref.doc_short_id)
            .await?
            .ok_or_else(|| {
                crate::Error::InvalidDocument(format!(
                    "document short ID {} has no canonical DocID",
                    doc_ref.doc_short_id
                ))
            })
    }

    /// Get delta data from delta. An Immutable block's is its map of field
    /// name to value.
    pub(super) fn get_delta_data(&self, delta: &CrdtDelta) -> crate::Result<Option<Vec<u8>>> {
        if let CrdtDelta::Immutable(payload) = delta {
            return payload.encode_fields().map(Some).map_err(|error| {
                crate::Error::Serialization(format!("Failed to encode immutable delta: {error}"))
            });
        }
        Ok(delta
            .field()
            .filter(|field| !field.data.is_empty())
            .map(|field| field.data.to_vec()))
    }

    /// The `fields` an Immutable block's commit lists, sorted as its map is.
    pub(super) fn get_carried_fields(&self, delta: &CrdtDelta) -> Option<JsonValue> {
        match delta {
            CrdtDelta::Immutable(payload) => Some(JsonValue::Array(
                payload
                    .fields
                    .keys()
                    .map(|name| JsonValue::String(name.clone()))
                    .collect(),
            )),
            _ => None,
        }
    }

    /// Get schema version ID from delta
    pub(super) fn get_collection_version_id(&self, delta: &CrdtDelta) -> Option<String> {
        if let Some(field) = delta.field() {
            return Some(field.collection_version_id.to_owned());
        }
        match delta {
            CrdtDelta::Composite(d) => Some(d.collection_version_id.clone()),
            CrdtDelta::Immutable(d) => Some(d.collection_version_id.clone()),
            CrdtDelta::Collection(d) => Some(d.collection_version_id.clone()),
            CrdtDelta::CollectionSet(_) => None,
            CrdtDelta::FieldDefinition(_) => None,
            CrdtDelta::CollectionDefinition(_) => None,
            _ => None,
        }
    }

    /// Check if a string looks like a CIDv1.
    ///
    /// Go's CID library is more lenient and parses CIDs that have valid multibase
    /// prefixes but invalid hash components. Rust's library is stricter and rejects
    /// these. This function detects strings that "look like" CIDv1 so we can return
    /// a more appropriate error message for Go compatibility.
    pub fn looks_like_cidv1(s: &str) -> bool {
        if s.len() < 40 {
            return false;
        }
        s.starts_with("bafy")
            || s.starts_with("bafk")
            || s.starts_with("bafz")
            || s.starts_with("bafr")
            || s.starts_with("Qm")
    }
}
