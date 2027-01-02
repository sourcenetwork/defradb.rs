//! The app's say over which documents a peer may receive.
//!
//! Installed once, before any serving path answers, through
//! [`crate::database::DB::set_peer_read_validator`]. It is asked on document
//! sync, block requests and collection history, and it narrows: a `false`
//! refuses what the other checks of this node would serve, a `true` grants
//! nothing they refuse.

use std::sync::Arc;

use async_trait::async_trait;
use defra_core::thread_bounds::MaybeSendSync;
use document::NormalValue;
use schema::CollectionVersion;

use crate::database::DB;
use crate::merge::governance::DbMergeView;
pub use crate::merge::governance::FieldValue;

/// One question about what a peer may receive.
pub struct PeerReadRequest<'a> {
    /// The peer id the transport proves, never one the request names.
    pub peer_id: &'a str,
    /// The stable id of the collection the document belongs to.
    pub collection_id: &'a str,
    /// The same collection by name.
    pub collection_name: &'a str,
    /// The document asked about, by its canonical id: an old id this node
    /// still maps is resolved before the validator is asked. `None` names a
    /// collection commit, which names no document.
    pub doc_id: Option<&'a str>,
    /// This node's view of the document, read from one snapshot taken for
    /// this answer and dropped after it.
    pub view: &'a dyn PeerReadView,
}

/// What a [`PeerReadValidator`] may read to decide.
#[cfg_attr(not(target_arch = "wasm32"), async_trait)]
#[cfg_attr(target_arch = "wasm32", async_trait(?Send))]
pub trait PeerReadView: MaybeSendSync {
    /// The merged fields of the document the request names, deleted ones
    /// included: those `names` picks, or every field when `names` is empty.
    /// `None` when the document is not merged here.
    async fn fields(&self, names: &[&str]) -> crate::Result<Option<Vec<(String, FieldValue)>>>;

    /// Document IDs in `collection` whose merged `field` equals `value`;
    /// only an `@immutable` scalar LWW field may be looked up. The document
    /// the request names is included, and deleted documents are too.
    async fn find_documents(
        &self,
        collection: &str,
        field: &str,
        value: &NormalValue,
    ) -> crate::Result<Vec<String>>;
}

/// Decides which documents a peer may receive.
///
/// Asked for each answer to a document sync, block or collection history
/// request. Nothing it decides is kept, so a peer that loses access gets
/// nothing from the next answer on. It may await while it decides: the serving
/// path holds no lock and no write transaction; a view that was read keeps its
/// snapshot until the answer.
///
/// It is not asked about an encrypted-search artifact query, a key request, or
/// a document this node pushes to a replicator or on a topic: those keep the
/// answers they have.
#[cfg_attr(not(target_arch = "wasm32"), async_trait)]
#[cfg_attr(target_arch = "wasm32", async_trait(?Send))]
pub trait PeerReadValidator: MaybeSendSync {
    /// Whether this validator decides what peers may receive from
    /// `collection`. A collection it does not govern is served as if no
    /// validator were installed; the node still looks the collection up.
    fn governs(&self, collection: &CollectionVersion) -> bool;

    /// Whether `request.peer_id` may receive the document it names. An `Err`
    /// refuses.
    async fn may_receive(&self, request: &PeerReadRequest<'_>) -> crate::Result<bool>;
}

/// The view one answer reads.
struct SnapshotPeerReadView<'a> {
    view: &'a DbMergeView<'a>,
    collection: &'a str,
    doc_id: Option<&'a str>,
}

#[cfg_attr(not(target_arch = "wasm32"), async_trait)]
#[cfg_attr(target_arch = "wasm32", async_trait(?Send))]
impl PeerReadView for SnapshotPeerReadView<'_> {
    async fn fields(&self, names: &[&str]) -> crate::Result<Option<Vec<(String, FieldValue)>>> {
        let Some(doc_id) = self.doc_id else {
            return Ok(None);
        };
        self.view
            .document_fields(self.collection, doc_id, names)
            .await
            .map_err(crate::Error::Other)
    }

    async fn find_documents(
        &self,
        collection: &str,
        field: &str,
        value: &NormalValue,
    ) -> crate::Result<Vec<String>> {
        use crate::merge::governance::MergeView;
        self.view.find_documents(collection, field, value).await
    }
}

/// The canonical id of the document an old `doc_id` of `collection` names: `doc_id`
/// itself when this node maps it to no other id.
pub async fn canonical_doc_id(
    db: &Arc<DB>,
    collection: &CollectionVersion,
    doc_id: &str,
) -> crate::Result<Option<String>> {
    let view = DbMergeView::over_db(db);
    let canonical = view
        .canonical_doc_id(&collection.name, doc_id)
        .await
        .map_err(crate::Error::Other);
    view.finish().await;
    canonical.map(|canonical| Some(canonical.unwrap_or_else(|| doc_id.to_string())))
}

/// Ask `validator` whether `peer_id` may receive `doc_id` of `collection`.
///
/// All reads of the answer come from one read-only snapshot, taken here and
/// dropped before this returns. `doc_id` is the document's canonical id, as
/// [`canonical_doc_id`] resolves it.
pub async fn may_receive(
    db: &Arc<DB>,
    validator: &Arc<dyn PeerReadValidator>,
    peer_id: &str,
    collection: &CollectionVersion,
    doc_id: Option<&str>,
) -> crate::Result<bool> {
    let view = DbMergeView::over_db(db);
    let answer = {
        let read = SnapshotPeerReadView {
            view: &view,
            collection: &collection.name,
            doc_id,
        };
        let request = PeerReadRequest {
            peer_id,
            collection_id: &collection.collection_id,
            collection_name: &collection.name,
            doc_id,
            view: &read,
        };
        validator.may_receive(&request).await
    };
    view.finish().await;
    answer
}

/// Whether an installed validator governs `collection`.
pub fn governs(validator: &Arc<dyn PeerReadValidator>, collection: &CollectionVersion) -> bool {
    validator.governs(collection)
}
