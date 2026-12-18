//! Purging documents by DocID: a hard delete on this node only, with no
//! CRDT operation and nothing replicated. The document's block history goes
//! with it, unless its collection is branchable, whose collection DAG links
//! that history. One engine-retried attempt removes every named document; a
//! conflict re-runs it on fresh reads. `proofs/tla/Purge.tla` models it.

use std::sync::Arc;

use cid::Cid;
use rapidhash::{HashSetExt, RapidHashSet};
use storage::keys::{
    DataStoreKey, DatastoreSE, HeadstorePriorityKey, InstanceType, PrimaryDataStoreKey,
};

use super::*;

impl crate::database::DB {
    /// [`Self::purge_by_doc_ids_as`] for `identity`, or for the identity
    /// acting in [`defra_core::RequestContext::ambient`] when there is none.
    pub async fn purge_by_doc_ids(
        self: &Arc<Self>,
        name: &str,
        doc_ids: &[document::DocID],
        identity: Option<&identity::Did>,
    ) -> Result<usize> {
        self.purge_by_doc_ids_as(&crate::access::nac::ambient_as(identity), name, doc_ids)
            .await
    }

    /// Permanently remove the documents `doc_ids` name from this node: their
    /// values, index entries, primary keys, heads, every DocID alias and the
    /// access-control objects this node holds for them, and every block of
    /// their histories that no other document owns. In a
    /// branchable collection the blocks stay, since the collection DAG links
    /// them, but no longer name the purged documents as owners. Nothing is
    /// replicated. A DocID that names no document is skipped. Returns how
    /// many documents were purged, once the purge has committed. Checked
    /// against the node permission of a collection truncate.
    #[instrument(skip(self, context, doc_ids), fields(collection = %name, docs = doc_ids.len()), name = "db.purge_by_doc_ids")]
    pub async fn purge_by_doc_ids_as(
        self: &Arc<Self>,
        context: &defra_core::RequestContext,
        name: &str,
        doc_ids: &[document::DocID],
    ) -> Result<usize> {
        let Some(collection) = self.get_collection(name)? else {
            self.check_node_access_as(context, acp::nac::NodePermission::CollectionTruncate)
                .await?;
            return Err(Error::CollectionNotFound(name.to_string()));
        };
        let db = Arc::clone(self);
        let context = context.clone();
        let doc_ids = doc_ids.to_vec();
        let purged = self
            .transact_db(move |txn| {
                let (db, context, collection, doc_ids) = (
                    Arc::clone(&db),
                    context.clone(),
                    collection.clone(),
                    doc_ids.clone(),
                );
                Box::pin(async move {
                    let collection = txn
                        .load_collection_for_write_attempt(collection.name(), &collection)
                        .await?;
                    db.check_collection_access_in_txn(
                        &context,
                        txn.acpstore()?,
                        collection.collection_id(),
                        acp::nac::NodePermission::CollectionTruncate,
                    )
                    .await?;
                    db.purge_documents(txn, &collection, &doc_ids, AcpObjects::Release, false)
                        .await
                })
            })
            .await?;
        tracing::info!(collection = %name, purged, "Purged documents");
        Ok(purged)
    }

    /// [`Self::purge_by_doc_ids_as`] for a backup import's headless entry: the
    /// purge is an import write, so the transaction checks that the caller may
    /// still import (`defra.backup.car.import`). It needs no collection
    /// truncate permission: a headless purge applies the backup's own purge,
    /// as a peer merge would.
    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) async fn purge_imported_docs_as(
        self: &Arc<Self>,
        context: &defra_core::RequestContext,
        name: &str,
        doc_ids: &[document::DocID],
    ) -> Result<usize> {
        let Some(collection) = self.get_collection(name)? else {
            let txn = self.new_txn(true).await?;
            let decided = crate::backup::allowed_in(context, self, &txn).await;
            let _ = txn.discard();
            decided?;
            return Err(Error::CollectionNotFound(name.to_string()));
        };
        let db = Arc::clone(self);
        let context = context.clone();
        let doc_ids = doc_ids.to_vec();
        self.transact_db(move |txn| {
            let (db, context, collection, doc_ids) = (
                Arc::clone(&db),
                context.clone(),
                collection.clone(),
                doc_ids.clone(),
            );
            Box::pin(async move {
                crate::backup::allowed_in(&context, &db, txn).await?;
                let collection = txn
                    .load_collection_for_write_attempt(collection.name(), &collection)
                    .await?;
                db.purge_documents(txn, &collection, &doc_ids, AcpObjects::Release, true)
                    .await
            })
        })
        .await
    }

    /// Remove the documents `doc_ids` name from `collection` in `txn`, with
    /// their `@chunk` chunks, and return how many there were. Each document
    /// is counted once, however many of its aliases `doc_ids` names; a DocID
    /// with no document is skipped. `acp` says whether their ACP objects go
    /// too.
    pub(crate) async fn purge_documents(
        &self,
        txn: &DbTxn,
        collection: &Collection,
        doc_ids: &[document::DocID],
        acp: AcpObjects,
        imported: bool,
    ) -> Result<usize> {
        if !imported {
            crate::chunk::ensure_admin_changeable(collection.schema())?;
        }
        let chunk_collections = crate::chunk::purge::collections(txn, collection).await?;
        if !chunk_collections.is_empty() {
            // Chunks name their parent's canonical DocID, and the purge drops its mapping.
            let mut parents = Vec::with_capacity(doc_ids.len());
            {
                let systemstore = txn.systemstore()?;
                for doc_id in doc_ids {
                    if let Some((_, canonical)) = collection
                        .resolve_doc_identity(&systemstore, doc_id)
                        .await?
                    {
                        parents.push(canonical.to_string());
                    }
                }
            }
            for chunks_col in &chunk_collections {
                txn.validate_collection_for_write(chunks_col).await?;
                let chunk_ids = crate::chunk::purge::doc_ids(txn, chunks_col, &parents).await?;
                self.purge_rows(txn, chunks_col, &chunk_ids, acp).await?;
            }
        }
        self.purge_rows(txn, collection, doc_ids, acp).await
    }

    async fn purge_rows(
        &self,
        txn: &DbTxn,
        collection: &Collection,
        doc_ids: &[document::DocID],
        acp: AcpObjects,
    ) -> Result<usize> {
        let datastore = txn.datastore()?;
        let headstore = txn.headstore()?;
        let blockstore = txn.blockstore()?;
        let systemstore = txn.systemstore()?;

        let index_manager = crate::IndexManager::from_indexes(
            collection.resolved_root_id(),
            collection.schema(),
            collection.write_indexes(),
            collection.crdts(),
        )?
        .with_vector_caches(self.vector_codes())
        .with_drains(Some(&self.owed.requests));
        let mut seen = RapidHashSet::new();
        let mut targets = Vec::with_capacity(doc_ids.len());
        let mut aliases_to_delete = RapidHashSet::new();

        for doc_id in doc_ids {
            let Some((doc_short_id, canonical_doc_id)) = collection
                .resolve_doc_identity(&systemstore, doc_id)
                .await?
            else {
                continue;
            };
            if !seen.insert(doc_short_id) {
                continue;
            }
            let mut aliases =
                crate::docid::map::get_doc_id_aliases(&systemstore, doc_short_id).await?;
            let canonical = canonical_doc_id.to_string();
            if !aliases.contains(&canonical) {
                aliases.push(canonical);
            }
            aliases_to_delete.extend(aliases.iter().cloned());
            targets.push((doc_short_id, canonical_doc_id, aliases));
        }
        if targets.is_empty() {
            return Ok(0);
        }

        let se_prefix = DatastoreSE::collection_prefix(collection.collection_id());
        let mut se_iter = datastore
            .iterator(IterOptions::new().with_prefix(se_prefix))
            .await
            .map_err(Error::from)?;
        let mut se_keys = Vec::new();
        while let Some(pair) = se_iter.next().await.map_err(Error::Storage)? {
            if extract_last_path_segment_str(&pair.key)
                .is_some_and(|doc_id| aliases_to_delete.contains(&doc_id))
            {
                se_keys.push(pair.key.to_vec());
            }
        }
        se_iter.close().await.map_err(Error::Storage)?;
        for key in se_keys {
            datastore.delete(&key).await.map_err(Error::from)?;
        }

        for (doc_short_id, canonical_doc_id, aliases) in &targets {
            let doc_short_id = *doc_short_id;
            // Index entries are keyed by the field values, so they go before
            // the values do.
            if let Some((doc, _)) = collection
                .get_with_datastore_include_deleted(
                    &datastore,
                    doc_short_id,
                    canonical_doc_id,
                    true,
                )
                .await?
            {
                index_manager
                    .on_document_delete(&datastore, &doc, doc_short_id, collection.schema())
                    .await?;
            }
            for key in [
                collection.doc_key(doc_short_id),
                collection.deleted_key(doc_short_id),
                collection.version_key(doc_short_id),
                PrimaryDataStoreKey::new(collection.resolved_root_id(), doc_short_id).bytes(),
            ] {
                datastore.delete(&key).await.map_err(Error::from)?;
            }
            for instance_type in [
                InstanceType::Value,
                InstanceType::Priority,
                InstanceType::Deleted,
            ] {
                delete_prefix(
                    &datastore,
                    DataStoreKey::document_prefix(
                        collection.resolved_root_id(),
                        instance_type,
                        doc_short_id,
                    ),
                )
                .await?;
            }

            crate::document_projection::project_document(
                &(datastore),
                collection.name(),
                &canonical_doc_id.to_string(),
            )
            .await?;

            let heads = crate::block::heads::document::load(&headstore, doc_short_id).await?;
            let block_cids = crate::block::heads::document::live_cids(&heads);
            let genesis = if acp == AcpObjects::Release {
                genesis_cid(&blockstore, &block_cids).await?
            } else {
                None
            };
            headstore
                .delete(&crate::block::heads::document::set_key(doc_short_id))
                .await
                .map_err(Error::from)?;
            delete_prefix(
                &headstore,
                HeadstorePriorityKey::document_prefix(doc_short_id),
            )
            .await?;

            if collection.schema().is_branchable {
                crate::block::cleanup::drop_dag_owners(
                    &blockstore,
                    &systemstore,
                    &block_cids,
                    aliases,
                )
                .await?;
            } else {
                crate::block::cleanup::delete_owned_dag_for_owners(
                    &blockstore,
                    &systemstore,
                    &block_cids,
                    aliases,
                )
                .await?;
            }
            crate::docid::map::delete_doc_id_mappings(&systemstore, doc_short_id).await?;
            crate::read::related_history::forget(&systemstore, doc_short_id).await?;
            if acp == AcpObjects::Release {
                crate::collection::acp::release_purged_doc_objects(
                    self.document_acp(),
                    txn.acpstore()?,
                    collection.schema(),
                    aliases.iter().map(String::as_str),
                )
                .await?;
                // A purge ends the document's created marks: a document added
                // again under the same DocID is not the backup's creation, and
                // an unchanged incremental must not restore an old grant on it
                // (`defra.backup.car.import.access_control`).
                invalidate_created_marks(
                    &systemstore,
                    genesis.iter().copied().map(|cid| cid.to_string()),
                    aliases.iter().cloned(),
                )
                .await?;
            }
        }
        Ok(targets.len())
    }
}

/// The genesis composite of the history reachable from `heads`: the oldest
/// composite with no parents, the lowest CID if a history has more than one.
async fn genesis_cid(blockstore: &NamespaceView, heads: &[Cid]) -> Result<Option<Cid>> {
    let mut stack = heads.to_vec();
    let mut seen = RapidHashSet::new();
    let mut genesis = None;
    while let Some(cid) = stack.pop() {
        if !seen.insert(cid) {
            continue;
        }
        let Some(block) = crate::block::cleanup::load_block(blockstore, &cid).await? else {
            continue;
        };
        if matches!(
            block.delta,
            defra_core::block::CrdtDelta::Composite(_)
                | defra_core::block::CrdtDelta::Collection(_)
        ) && block.heads.as_deref().unwrap_or_default().is_empty()
            && genesis.is_none_or(|first| cid < first)
        {
            genesis = Some(cid);
        }
        stack.extend(block.all_links());
    }
    Ok(genesis)
}

/// Deletes the import's created marks for the documents whose genesis CIDs and
/// DocIDs are given, across every backup header a node may hold. A validated
/// scan so a mark a concurrent import writes first conflicts with the purge
/// instead of surviving it.
async fn invalidate_created_marks(
    systemstore: &NamespaceView,
    genesis: impl IntoIterator<Item = String>,
    doc_ids: impl IntoIterator<Item = String>,
) -> Result<()> {
    let genesis: RapidHashSet<String> = genesis.into_iter().collect();
    let doc_ids: RapidHashSet<String> = doc_ids.into_iter().collect();
    if genesis.is_empty() && doc_ids.is_empty() {
        return Ok(());
    }
    let prefix = "/backup/created/";
    let opts = IterOptions::new()
        .with_prefix(prefix.as_bytes().to_vec())
        .with_keys_only(true)
        .with_validation(true);
    let mut iter = systemstore.iterator(opts).await.map_err(Error::from)?;
    loop {
        let mut keys = Vec::new();
        let mut seen = 0;
        while seen < crate::index::pages::PAGE_ITEMS {
            match iter.next().await.map_err(Error::Storage)? {
                Some(pair) => {
                    seen += 1;
                    let key = pair.key;
                    let Some(text) = std::str::from_utf8(&key).ok() else {
                        continue;
                    };
                    let parts: Vec<&str> = text.split('/').collect();
                    if parts.len() == 6
                        && parts[1] == "backup"
                        && parts[2] == "created"
                        && ((parts[4] == "genesis" && genesis.contains(parts[5]))
                            || (parts[4] == "doc" && doc_ids.contains(parts[5])))
                    {
                        keys.push(key.to_vec());
                    }
                }
                None => break,
            }
        }
        for key in keys {
            systemstore.delete(&key).await.map_err(Error::from)?;
        }
        if seen < crate::index::pages::PAGE_ITEMS {
            break;
        }
        workers::yield_now().await;
    }
    iter.close().await.map_err(Error::Storage)
}

/// What a purge does with the ACP objects of the documents it removes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum AcpObjects {
    /// Remove them with the history, so a DocID added again takes no old
    /// grant: a purge.
    Release,
    /// Keep them, as Go's truncate does (`go.collection.truncate.acp`).
    Keep,
}
