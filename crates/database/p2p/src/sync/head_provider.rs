//! Document head provider trait for DocSync.
//!
//! This trait allows the coordinator to query document heads from the database
//! without having a direct dependency on the DB crate.

use async_trait::async_trait;
use cid::Cid;
use serde_json::Value as JsonValue;

use crate::error::Result;

/// Trait for providing document and collection head CIDs.
///
/// This is used by the SyncCoordinator to respond to DocSync and BranchableSync requests.
/// The implementation should query the headstore for composite heads.
#[cfg_attr(not(target_arch = "wasm32"), async_trait)]
#[cfg_attr(target_arch = "wasm32", async_trait(?Send))]
pub trait DocumentHeadProvider: defra_core::thread_bounds::MaybeSendSync {
    /// Get the composite head CIDs for a document.
    ///
    /// Returns the CIDs stored at /d/{doc_id}/C/{cid} in the headstore.
    /// Returns an empty vector if the document doesn't exist.
    async fn get_document_heads(&self, doc_id: &str) -> Result<Vec<Cid>>;

    /// Get the head CIDs for a branchable collection.
    ///
    /// Returns the CIDs stored at /c/{collection_short_id}/{cid} in the headstore.
    /// Returns an empty vector if the collection has no heads.
    async fn get_collection_heads(&self, collection_id: &str) -> Result<Vec<Cid>>;

    /// The merged form of `doc_id` in `collection_id`, as a replication
    /// filter sees it, or `None` when this node cannot read that document.
    async fn get_document_json(
        &self,
        _collection_id: &str,
        _doc_id: &str,
    ) -> Result<Option<JsonValue>> {
        Ok(None)
    }

    /// The stable collection ID a schema version belongs to.
    async fn collection_id_for_version(&self, _version_id: &str) -> Result<Option<String>> {
        Ok(None)
    }

    /// The documents that sync with `doc_id`, such as a parent's `@chunk` chunks.
    async fn following_doc_ids(&self, _doc_id: &str) -> Result<Vec<String>> {
        Ok(Vec::new())
    }
}

/// No-op implementation that returns empty heads.
///
/// Use this when head lookup is not needed.
pub struct NoOpHeadProvider;

#[cfg_attr(not(target_arch = "wasm32"), async_trait)]
#[cfg_attr(target_arch = "wasm32", async_trait(?Send))]
impl DocumentHeadProvider for NoOpHeadProvider {
    async fn get_document_heads(&self, _doc_id: &str) -> Result<Vec<Cid>> {
        Ok(Vec::new())
    }

    async fn get_collection_heads(&self, _collection_id: &str) -> Result<Vec<Cid>> {
        Ok(Vec::new())
    }
}
