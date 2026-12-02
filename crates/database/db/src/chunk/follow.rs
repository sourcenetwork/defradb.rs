//! The chunks a document sync of a parent sends with it.

use document::{DocID, NormalValue};
use storage::corekv::Store;

use crate::chunk::hash::distinct;
use crate::chunk::owner::ChunkOwner;
use crate::chunk::split::split;
use crate::chunk::sync::ChunkCollection;
use crate::database::DB;
use crate::error::Result;
use crate::txn::DbTxn;

/// The DocIDs of the current chunks of `doc_id` a peer can't make: with
/// vectors, encrypted, or of a protected parent, whose writer signs them.
pub(crate) async fn current_chunk_ids<S>(
    db: &DB<S>,
    txn: &DbTxn<S>,
    doc_id: &str,
) -> Result<Vec<String>>
where
    S: Store + 'static,
{
    let systemstore = txn.systemstore()?;
    let Some(doc_ref) = crate::docid::map::get_doc_ref(&systemstore, doc_id).await? else {
        return Ok(Vec::new());
    };
    let Some(parent) = db.find_collection_by_root_id(doc_ref.collection_short_id) else {
        return Ok(Vec::new());
    };
    if parent.schema().chunked_fields.is_empty() {
        return Ok(Vec::new());
    }
    let Some(doc) = parent
        .get_with_datastore(
            &txn.datastore()?,
            doc_ref.doc_short_id,
            &DocID::from_string(doc_id)?,
        )
        .await?
    else {
        return Ok(Vec::new());
    };
    let mut ids = Vec::new();
    for chunked in &parent.schema().chunked_fields {
        let Some(text) = doc.get(&chunked.field_name).and_then(NormalValue::as_str) else {
            continue;
        };
        let owner = ChunkOwner {
            collection: parent.name(),
            field: &chunked.field_name,
            doc_id,
        };
        let target = ChunkCollection::open(txn, &chunked.collection(parent.name()))
            .await
            .map_err(|error| owner.name_in(error))?;
        // A peer's merge makes the others itself, under the same IDs.
        if parent.schema().policy.is_none()
            && target.collection.schema().vector_embeddings.is_empty()
            && !encrypts(txn, doc_ref, &chunked.field_name).await?
        {
            continue;
        }
        let config = crate::chunk::chunk_config(parent.name(), chunked)?;
        let chunks = split(text, &config);
        for chunk in distinct(&chunks) {
            let short_ids = target
                .chunks_with(doc_id, &chunk.hash)
                .await
                .map_err(|error| owner.name_in(error))?;
            for short_id in short_ids {
                match crate::docid::map::get_doc_id(&systemstore, short_id).await? {
                    Some(chunk_id) => ids.push(chunk_id),
                    None => tracing::warn!(
                        chunks = %target.collection.name(),
                        doc_short_id = short_id,
                        parent = owner.doc_id,
                        field = owner.field,
                        "chunk index names a document with no DocID; leaving it"
                    ),
                }
            }
        }
    }
    Ok(ids)
}

async fn encrypts<S>(
    txn: &DbTxn<S>,
    parent: storage::keys::doc_id_index::DocRef,
    field: &str,
) -> Result<bool>
where
    S: Store + 'static,
{
    crate::block::builder::encrypts_field(&txn.blockstore()?, &txn.headstore()?, parent, field)
        .await
        .map_err(crate::error::Error::Other)
}
