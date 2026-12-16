//! A document's state made equal to the merge of its valid blocks, by
//! replaying them, in the transaction whose judgement changed which blocks
//! count. Secondary indexes follow the difference between the old state and
//! the new, unique ones by the merge path's rule (the smallest DocID keeps a
//! contested value). A document whose create is void, or with no valid
//! block, does not exist for queries; a valid delete deletes it.
//!
//! Judging needs no key; rebuilding does. An encrypted field block is
//! opened with the key this node holds for it. When a valid block's key is
//! not held, the document is not rebuilt at all: its previous state stays,
//! so no field falls back to an older value or goes missing, and the
//! document stays owed a judgement until the key is local.

use std::collections::BTreeSet;

use cid::Cid;
use datastore::NamespaceView;
use defra_core::block::{Block, CrdtDelta};
use document::DocID;
use rapidhash::{HashMapExt as _, RapidHashMap};
use storage::namespace::Namespace;

use super::error::{store, Result};
use crate::collection::value::FieldOrder;
use crate::collection::Collection;
use crate::index::IndexManager;

/// The views of one transaction a rebuild writes through.
pub(crate) struct Views {
    pub(crate) datastore: NamespaceView,
    pub(crate) systemstore: NamespaceView,
    pub(crate) blockstore: NamespaceView,
    pub(crate) encstore: NamespaceView,
}

impl Views {
    pub(crate) fn of(systemstore: &NamespaceView) -> Self {
        Self {
            datastore: systemstore.sibling(Namespace::Datastore),
            systemstore: systemstore.clone(),
            blockstore: systemstore.sibling(Namespace::Blockstore),
            encstore: systemstore.sibling(Namespace::Encstore),
        }
    }
}

/// Whether the last rebuild of `doc_id` waited for a key.
pub(crate) async fn waiting(systemstore: &NamespaceView, doc_id: &str) -> Result<bool> {
    Ok(systemstore
        .get(&super::keys::key_wait(doc_id))
        .await
        .map_err(store)?
        .is_some())
}

/// What a rebuild did.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Rebuilt {
    /// The state is the merge of the valid blocks.
    Done,
    /// A valid block's key is not held here: the state was left as it was.
    KeyWait(Cid),
}

/// The key of the encryption block `cid`, when this node holds it: in its
/// encstore, or in its blockstore as received.
async fn held_key(views: &Views, cid: &Cid) -> Result<Option<Vec<u8>>> {
    let key = cid.to_bytes();
    let bytes = match views.encstore.get(&key).await.map_err(store)? {
        Some(bytes) => Some(bytes),
        None => views.blockstore.get(&key).await.map_err(store)?,
    };
    Ok(bytes
        .and_then(|bytes| defra_core::Encryption::from_dag_cbor(&bytes).ok())
        .map(|encryption| encryption.key.to_vec()))
}

async fn load(blockstore: &NamespaceView, cid: &Cid) -> Result<Option<Block>> {
    let Some(bytes) = blockstore.get(&cid.to_bytes()).await.map_err(store)? else {
        return Ok(None);
    };
    Ok(Block::from_dag_cbor(&bytes).ok())
}

/// The valid composites and the field blocks they link, opened, in replay
/// order; or the first encryption block whose key is not held.
async fn replayed(
    views: &Views,
    valid: &BTreeSet<Cid>,
) -> Result<std::result::Result<(Vec<(Cid, Block)>, bool), Cid>> {
    let blockstore = &views.blockstore;
    let mut blocks = Vec::new();
    let mut deleted = false;
    for cid in valid {
        let Some(composite) = load(blockstore, cid).await? else {
            continue;
        };
        if matches!(&composite.delta, CrdtDelta::Composite(payload) if payload.status == 2) {
            deleted = true;
        }
        for link in composite.links.iter().flatten() {
            let Some(mut field) = load(blockstore, &link.link).await? else {
                continue;
            };
            if let Some(encryption) = field.encryption {
                let Some(key) = held_key(views, &encryption).await? else {
                    return Ok(Err(encryption));
                };
                let Some(data) = field.delta.field_data_mut() else {
                    continue;
                };
                let Ok(plain) = crypto::encryption::aes::decrypt_aes(None, data, &key, &[]) else {
                    return Ok(Err(encryption));
                };
                *data = plain;
            }
            blocks.push((link.link, field));
        }
        blocks.push((*cid, composite));
    }
    blocks.sort_by_key(|(cid, block)| (block.delta.priority(), *cid));
    Ok(Ok((blocks, deleted)))
}

/// Make the state of `doc_id` (short ID `doc_short_id` in `collection`)
/// the merge of the blocks `valid`, which counted as `before` until now; `exists` says whether its create counts.
/// `requests` asks deferred indexes to drain; `se_key` regenerates the
/// searchable-encryption artifacts.
#[allow(clippy::too_many_arguments)]
pub(crate) async fn rebuild(
    views: &Views,
    requests: Option<&crate::owed::Requests>,
    collection: &Collection,
    doc_id: &str,
    doc_short_id: u64,
    before: &BTreeSet<Cid>,
    valid: &BTreeSet<Cid>,
    exists: bool,
    se_key: Option<&[u8]>,
) -> Result<Rebuilt> {
    let datastore = &views.datastore;
    let systemstore = &views.systemstore;
    let id = DocID::from_string(doc_id)
        .map_err(|e| crate::Error::InvalidDocument(format!("invalid DocID {doc_id}: {e}")))?;
    let old = collection
        .get_with_datastore(datastore, doc_short_id, &id)
        .await?;
    let schema = collection.schema();
    let index =
        IndexManager::from_collection(collection.resolved_root_id(), schema, collection.crdts())
            .map(|manager| manager.with_drains(requests).for_replicated_writes())
            .map_err(|e| crate::Error::Other(e.to_string()))?;
    let deleted_key = storage::keys::deleted_doc_key(collection.collection_id(), doc_short_id);
    let waiting = super::keys::key_wait(doc_id);
    let (blocks, deleted) = match replayed(views, valid).await? {
        Ok(replayed) => replayed,
        Err(missing) => {
            systemstore.set(&waiting, &[1]).await.map_err(store)?;
            return Ok(Rebuilt::KeyWait(missing));
        }
    };
    systemstore.delete(&waiting).await.map_err(store)?;
    if !exists || valid.is_empty() || deleted {
        if let Some(old) = &old {
            index
                .on_document_delete(datastore, old, doc_short_id, schema)
                .await
                .map_err(|e| crate::Error::Other(e.to_string()))?;
            collection.release_series(datastore, old).await?;
        }
        datastore
            .delete(&collection.doc_key(doc_short_id))
            .await
            .map_err(store)?;
        if exists && deleted {
            datastore.set(&deleted_key, &[0x01]).await.map_err(store)?;
        } else {
            datastore.delete(&deleted_key).await.map_err(store)?;
        }
    } else {
        let (mut new, priorities) = crate::read::versioned::replay_with_priorities(
            collection.crdts(),
            &collection.schema_arc(),
            &blocks,
            doc_id,
        )?;
        new.set_deleted(false);
        new.set_collection_version_id(collection.version_id());
        datastore.delete(&deleted_key).await.map_err(store)?;
        let mut orders = RapidHashMap::with_capacity(priorities.len());
        for (name, priority) in priorities {
            orders.insert(
                name,
                FieldOrder {
                    priority,
                    raw_value: None,
                },
            );
        }
        collection
            .put_document_value(datastore, doc_short_id, &new, false, Some(&orders))
            .await?;
        match &old {
            Some(old) => index
                .on_document_update_merge(datastore, systemstore, old, &new, doc_short_id, schema)
                .await
                .map(|_| ()),
            None => index
                .on_document_create_merge(datastore, systemstore, &new, doc_short_id, schema)
                .await
                .map(|_| ()),
        }
        .map_err(|e| crate::Error::Other(e.to_string()))?;
        if let Some(key) = se_key {
            let values: RapidHashMap<String, document::NormalValue> = new
                .field_names()
                .filter_map(|name| Some((name.to_owned(), new.get(name)?.clone())))
                .collect();
            let mut writer = datastore.clone();
            crate::merge::merge_handler::se_merge::generate_merge_artifacts(
                &mut writer,
                schema,
                doc_id,
                &values,
                key,
                None,
            )
            .await
            .map_err(|e| crate::Error::Other(e.to_string()))?;
        }
    }
    crate::event::updates::record_judged(
        systemstore,
        collection.resolved_root_id(),
        doc_id,
        doc_short_id,
        before,
        valid,
    )
    .await?;
    Ok(Rebuilt::Done)
}
