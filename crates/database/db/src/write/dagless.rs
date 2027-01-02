//! Writes of a `@dagless` collection. The stored value is the only record of a
//! document: no blocks, heads, block ownership or journals. A write still needs
//! three things the commit DAG otherwise gives it: a DocID, a priority above
//! the stored one, and a CID for its update event.

use bytes::Bytes;
use crdt::field::LwwField;
use datastore::NamespaceView;
use document::Document;
use schema::CollectionVersion;

use crate::block::builder::{derive_doc_id, BlockResult, ComputedBlocks, DocHeadsSnapshot, DocRef};
use crate::collection::Collection;
use crate::error::{Error, Result};

/// A write's result with an empty block: nothing was stored under its CID.
fn unstored(content: &[u8], doc_id: Option<&str>) -> Result<BlockResult> {
    let cid = defra_core::block::generate_cid_from_bytes(content)
        .map_err(|error| Error::Other(error.to_string()))?;
    Ok(BlockResult {
        cid,
        block: Bytes::new(),
        doc_id: doc_id.map_or_else(|| derive_doc_id(&cid), str::to_owned),
        field_cids: Vec::new(),
        signature_cids: Vec::new(),
        encryption_cids: Vec::new(),
    })
}

/// A create's identity: its DocID comes from one hash over the collection and
/// the document's values, so the same content derives the same DocID.
pub(crate) fn identify(
    doc: &Document,
    schema: &CollectionVersion,
    identity: DocRef,
) -> Result<ComputedBlocks> {
    // Each value in the encoding a register stores, which orders nested keys.
    let mut fields = doc
        .values()
        .iter()
        .filter(|(name, _)| name.as_str() != "_docID")
        .map(|(name, value)| {
            let stored = LwwField::stored(String::new(), 0, value.value())
                .map_err(|error| Error::Other(format!("failed to encode {name}: {error}")))?;
            Ok((name.as_str(), ciborium::Value::Bytes(stored.value)))
        })
        .collect::<Result<Vec<_>>>()?;
    fields.sort_unstable_by_key(|(name, _)| *name);
    let mut content = Vec::with_capacity(256);
    ciborium::into_writer(&(schema.collection_id.as_str(), &fields), &mut content)
        .map_err(|error| Error::Other(format!("failed to encode document: {error}")))?;
    Ok(ComputedBlocks {
        blockstore_entries: Vec::new(),
        headstore_entries: Vec::new(),
        head_write: storage::merge::head_set::Write::default(),
        collection_root_id: identity.collection_short_id,
        doc_short_id: identity.doc_short_id,
        block_result: unstored(&content, None)?,
        batch_signed: Vec::new(),
    })
}

/// An update's or a delete's identity: the document and the priority written.
pub(crate) fn changed(doc_id: &str, priority: u64) -> query::error::Result<BlockResult> {
    unstored(format!("{doc_id}/{priority}").as_bytes(), Some(doc_id))
        .map_err(|error| query::error::QueryError::execution(error.to_string()))
}

/// The priorities an update builds on, taken from the stored value: every
/// field at the document's highest, so each update writes above the one before
/// it, whichever fields they change, and has an event CID of its own. As for
/// the heads of any other document, the read is not validated: an update
/// writes above every write its transaction sees, and of two that overlap
/// either may win.
pub(crate) async fn load_update_heads(
    collection: &Collection,
    datastore: &NamespaceView,
    doc_short_id: u64,
) -> query::error::Result<DocHeadsSnapshot> {
    let stored = datastore
        .get_parts(&collection.doc_key(doc_short_id), &[])
        .await
        .map_err(|error| query::error::QueryError::execution(error.to_string()))?;
    let priority = stored
        .as_deref()
        .and_then(crdt::stored::StoredParts::decode)
        .and_then(|stored| stored.fields.values().map(|part| part.priority).max())
        .unwrap_or_default();
    let fields = &collection.schema().fields;
    Ok(DocHeadsSnapshot::at_priority(
        fields.iter().map(|field| field.name.clone()),
        priority,
    ))
}
