//! Field blocks of a custom CRDT type this node does not have. The merge that
//! meets one merges the rest of its composite and parks the block in the same
//! transaction: the block stays in the blockstore, its field's head is not
//! published, and a record names it. A node built with the type merges its
//! parked blocks in a background task, a page at a time, each in the
//! transaction that removes its record, so a replay that stops and runs again
//! merges each block exactly once. Until a block merges, its field reads as
//! the blocks merged so far give it (unset when none has). A block that
//! cannot merge moves, with the reason, to a failed record of its own, so it
//! never holds up the others; one whose key this node does not hold stays
//! parked, and the replay never asks a peer for it.
use super::*;
use datastore::BasicTxn;
use schema::CrdtName;
use std::sync::atomic::{AtomicUsize, Ordering};
use storage::corekv::IterOptions;
use storage::keys::headstore::HeadstoreDocKey;
use storage::keys::ParkedCrdtBlockKey;
use storage::namespace::Namespace;

/// The most parked records one scan reads, and so one slice of the replay
/// between yields.
const PAGE: usize = 64;

/// Where a block parks: its collection, document and field.
pub(super) struct Place<'a> {
    pub(super) collection: &'a str,
    pub(super) doc_id: &'a str,
    pub(super) doc_short_id: u64,
    pub(super) field: &'a str,
    pub(super) collection_id: Option<&'a str>,
    pub(super) priority: u64,
    pub(super) encrypted: bool,
    pub(super) first_block: bool,
}

/// A parked block read and decrypted outside the transaction that merges it.
#[derive(Clone)]
struct Ready {
    key: Vec<u8>,
    cid: Cid,
    delta: CrdtDelta,
    parents: Vec<Cid>,
    encrypted: bool,
    record: Parked,
}

/// What the replay needs of a parked block beyond its key.
#[derive(Clone, serde::Serialize, serde::Deserialize)]
struct Parked {
    cid: String,
    doc_id: String,
    doc_short_id: u64,
    collection_id: Option<String>,
    priority: u64,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    encrypted: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    first_block: bool,
    /// Why the block could not merge, on a failed record.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    error: Option<String>,
}

/// An index error as a merge error: a store failure stays one.
fn index_error(error: crate::index::error::Error) -> MergeError {
    match error {
        crate::index::error::Error::Storage(error) => {
            MergeError::Database(crate::error::Error::Storage(error))
        }
        error => MergeError::MergeFailed(crate::index::error::detail(&error).to_string()),
    }
}

impl<S, B> DbMergeHandler<S, B>
where
    S: Store,
    B: blockstore::Blockstore,
{
    /// Record the field block `cid`, of the type `crdt` this node lacks, for
    /// a later build that has the type, under a key of its own.
    pub(super) async fn park(
        &self,
        datastore: &NamespaceView,
        crdt: CrdtName,
        cid: &Cid,
        place: Place<'_>,
    ) -> std::result::Result<(), MergeError> {
        let mut record = Parked {
            cid: cid.to_string(),
            doc_id: place.doc_id.to_owned(),
            doc_short_id: place.doc_short_id,
            collection_id: place.collection_id.map(str::to_owned),
            priority: place.priority,
            encrypted: place.encrypted,
            first_block: place.first_block,
            error: None,
        };
        let key = ParkedCrdtBlockKey::new(
            crdt.as_str(),
            place.collection,
            place.doc_short_id,
            place.field,
            place.priority,
            record.cid.clone(),
        )
        .bytes();
        let systemstore = datastore.sibling(Namespace::Systemstore);
        // Two composites can park the same block; a first-block admission must not be lost.
        if !record.first_block {
            if let Some(stored) = systemstore
                .get(&key)
                .await
                .map_err(|error| MergeError::Storage(error.to_string()))?
            {
                record.first_block = serde_json::from_slice::<Parked>(&stored)
                    .is_ok_and(|stored| stored.first_block);
            }
        }
        let value = serde_json::to_vec(&record)
            .map_err(|error| MergeError::MergeFailed(error.to_string()))?;
        systemstore
            .set(&key, &value)
            .await
            .map_err(|error| MergeError::Storage(error.to_string()))?;
        tracing::warn!(
            %cid,
            %crdt,
            doc_id = place.doc_id,
            "{}; its block is kept and merges once the node registers the type",
            crdt::FieldCrdtError::Unregistered { crdt }
        );
        Ok(())
    }
}

impl<S, B> DbMergeHandler<S, B>
where
    S: Store + 'static,
    B: blockstore::Blockstore + 'static,
{
    /// Merge the parked blocks of the node's custom types in the background,
    /// on the database's pool.
    #[cfg(not(target_arch = "wasm32"))]
    fn start_parked_replay(self) -> workers::Background {
        let pool = self.db.pool().cloned();
        workers::spawn_background(
            pool.as_ref(),
            "db::parked_crdt_replay",
            move || async move {
                match self.replay_parked_merge().await {
                    Ok(0) => {}
                    Ok(merged) => {
                        tracing::info!(merged, "merged parked blocks of custom CRDT types")
                    }
                    Err(error) => tracing::error!(%error, "parked custom CRDT blocks stay parked"),
                }
            },
        )
    }

    /// Merge every parked block of a type the node has, a page at a time,
    /// each page in one transaction, and return how many merged. Within a
    /// field, blocks merge oldest first. A block that cannot merge fails on
    /// its own; one whose decryption key is not local stays parked for the
    /// next build.
    pub async fn replay_parked(&self) -> crate::Result<usize> {
        self.replay_parked_merge().await.map_err(crate::Error::from)
    }

    pub(crate) async fn replay_parked_merge(&self) -> std::result::Result<usize, MergeError> {
        let mut merged = 0;
        for crdt in self.db.crdts().custom_names() {
            let mut after = None;
            loop {
                let page = self.parked(crdt, after.take()).await?;
                let full = page.len() == PAGE;
                after = page.last().map(|(key, _)| key.clone());
                let mut ready = Vec::with_capacity(page.len());
                for (key, record) in page {
                    match self.ready(crdt, &record).await {
                        Ok(Some((cid, delta, parents, encrypted))) => ready.push(Ready {
                            key,
                            cid,
                            delta,
                            parents,
                            encrypted,
                            record,
                        }),
                        Ok(None) => {}
                        Err(error) if error.fails_block() => {
                            self.fail(&key, record, &error).await?;
                        }
                        Err(error) => return Err(error),
                    }
                }
                merged += self.replay_page(ready).await?;
                if !full {
                    break;
                }
                workers::yield_now().await;
            }
        }
        Ok(merged)
    }

    /// Up to a page of parked records of `crdt`, after the key `after`.
    async fn parked(
        &self,
        crdt: CrdtName,
        after: Option<Vec<u8>>,
    ) -> std::result::Result<Vec<(Vec<u8>, Parked)>, MergeError> {
        let storage = |error: storage::corekv::Error| MergeError::Storage(error.to_string());
        let txn = self.db.new_txn(true).await.map_err(MergeError::Database)?;
        let systemstore = txn.systemstore()?;
        let mut options =
            IterOptions::new().with_prefix(ParkedCrdtBlockKey::crdt_prefix(crdt.as_str()));
        if let Some(mut after) = after {
            after.push(0);
            options = options.with_start(after);
        }
        let mut iter = systemstore
            .iterator(options)
            .await
            .map_err(|error| MergeError::Storage(error.to_string()))?;
        let mut parked = Vec::with_capacity(PAGE);
        while parked.len() < PAGE {
            let Some(pair) = iter.next().await.map_err(storage)? else {
                break;
            };
            match serde_json::from_slice::<Parked>(&pair.value) {
                Ok(record) => parked.push((pair.key.to_vec(), record)),
                Err(_) => tracing::warn!(%crdt, "ignoring a malformed parked block record"),
            }
        }
        iter.close().await.map_err(storage)?;
        drop(systemstore);
        let _ = txn.discard();
        Ok(parked)
    }

    /// A parked block's CID, decrypted delta and parents, read outside the
    /// transaction that merges it; `None` when it stays parked.
    async fn ready(
        &self,
        crdt: CrdtName,
        record: &Parked,
    ) -> std::result::Result<Option<(Cid, CrdtDelta, Vec<Cid>, bool)>, MergeError> {
        let cid = Cid::try_from(record.cid.as_str())
            .map_err(|error| MergeError::BlockDecode(error.to_string()))?;
        let Some(bytes) = self
            .blockstore
            .get(&cid)
            .await
            .map_err(|error| MergeError::Storage(error.to_string()))?
        else {
            tracing::warn!(%cid, %crdt, "a parked block is missing from the blockstore");
            return Ok(None);
        };
        let block = Block::from_dag_cbor(&bytes)
            .map_err(|error| MergeError::BlockDecode(error.to_string()))?;
        let mut delta = block.delta.clone();
        if block.encryption.is_some() {
            if let Some(data) = delta.field_data_mut() {
                match self
                    .decrypt_block_data_locally(data, block.encryption.as_ref())
                    .await
                {
                    Ok(decrypted) => *data = decrypted,
                    Err(error) => {
                        tracing::warn!(%cid, %crdt, %error, "a parked block stays parked");
                        return Ok(None);
                    }
                }
            }
        }
        Ok(Some((
            cid,
            delta,
            block.heads.clone().unwrap_or_default(),
            record.encrypted || block.encryption.is_some(),
        )))
    }

    /// Merge a page of ready blocks in one transaction and return how many
    /// merged. A block that cannot merge fails, and the rest merge without it.
    async fn replay_page(&self, mut page: Vec<Ready>) -> std::result::Result<usize, MergeError> {
        loop {
            if page.is_empty() {
                return Ok(0);
            }
            let failed = Arc::new(AtomicUsize::new(usize::MAX));
            let kept = Arc::new(AtomicUsize::new(usize::MAX));
            match self.merge_page(&page, &failed, &kept).await {
                Ok(merged) => {
                    self.best_effort_finalize_linked_field_blocks(&merged).await;
                    return Ok(merged.len());
                }
                Err(error) => {
                    match (failed.load(Ordering::Acquire), kept.load(Ordering::Acquire)) {
                        (usize::MAX, usize::MAX) => return Err(error),
                        (usize::MAX, index) => {
                            let block = page.remove(index);
                            tracing::warn!(cid = block.record.cid, %error, "a parked block stays parked");
                        }
                        (index, _) => {
                            let block = page.remove(index);
                            self.fail(&block.key, block.record, &error).await?;
                        }
                    }
                }
            }
        }
    }

    /// One transaction merging `page`, decrypting with this node's own keys
    /// only, fetched before it; on a block's own error, `failed` names it,
    /// and on a key this node does not hold, `kept` does.
    async fn merge_page(
        &self,
        page: &[Ready],
        failed: &Arc<AtomicUsize>,
        kept: &Arc<AtomicUsize>,
    ) -> std::result::Result<Vec<Cid>, MergeError> {
        let tips: Vec<Cid> = page
            .iter()
            .flat_map(|block| block.parents.iter().copied())
            .collect();
        let handler = self.with_local_history_keys(&tips).await;
        let page: Arc<[Ready]> = page.iter().map(Ready::clone).collect();
        let (failed, kept) = (Arc::clone(failed), Arc::clone(kept));
        datastore::transact(
            self.db.store().as_ref(),
            self.db.options().retry_options(),
            move |txn| {
                let (handler, page, failed, kept) = (
                    handler.clone(),
                    Arc::clone(&page),
                    Arc::clone(&failed),
                    Arc::clone(&kept),
                );
                Box::pin(async move {
                    let mut merged = Vec::with_capacity(page.len());
                    for (index, block) in page.iter().enumerate() {
                        let replayed =
                            handler.replay_in_txn(txn, block).await.map_err(|error| {
                                if error.fails_block() {
                                    failed.store(index, Ordering::Release);
                                } else if error.needs_key() {
                                    kept.store(index, Ordering::Release);
                                }
                                datastore::Error::Abort(error)
                            })?;
                        if replayed {
                            merged.push(block.cid);
                        }
                    }
                    Ok(merged)
                })
            },
        )
        .await
        .map_err(|error| match error.into_abort() {
            Ok(error) => error,
            Err(error) => MergeError::Database(error.into()),
        })
    }

    /// Move the parked record at `key` to its failed record, with the reason,
    /// in one transaction.
    async fn fail(
        &self,
        key: &[u8],
        mut record: Parked,
        error: &MergeError,
    ) -> std::result::Result<(), MergeError> {
        tracing::error!(cid = record.cid, %error, "a parked block cannot merge and is set aside");
        let Some(failed) = ParkedCrdtBlockKey::failed(key) else {
            return Ok(());
        };
        record.error = Some(error.to_string());
        let value = serde_json::to_vec(&record)
            .map_err(|error| MergeError::MergeFailed(error.to_string()))?;
        let key = key.to_vec();
        datastore::transact(
            self.db.store().as_ref(),
            self.db.options().retry_options(),
            move |txn| {
                let (key, failed, value) = (key.clone(), failed.clone(), value.clone());
                Box::pin(async move {
                    let systemstore = txn.systemstore();
                    if systemstore.get(&key).await?.is_some() {
                        systemstore.delete(&key).await?;
                        systemstore.set(&failed, &value).await?;
                    }
                    Ok(())
                })
            },
        )
        .await
        .map_err(|error: datastore::Error| MergeError::Database(error.into()))
    }

    /// The parked block merged as its composite would have merged it: the
    /// field, its head, and the document value and indexes.
    async fn replay_in_txn(
        &self,
        txn: &mut BasicTxn,
        block: &Ready,
    ) -> std::result::Result<bool, MergeError> {
        let Ready {
            key,
            cid,
            delta,
            parents,
            encrypted,
            record,
        } = block;
        let storage = |error: storage::corekv::Error| MergeError::Storage(error.to_string());
        let mut datastore = txn.datastore();
        let headstore = txn.headstore();
        let systemstore = txn.systemstore();
        if systemstore
            .get(key)
            .await
            .map_err(|error| MergeError::Storage(error.to_string()))?
            .is_none()
        {
            return Ok(false);
        }
        let Some(field_delta) = delta.field() else {
            return Err(MergeError::UnsupportedDelta(
                "a parked block is not a field block".into(),
            ));
        };
        let field_name = field_delta.field_name.to_owned();
        let collection_version_id = field_delta.collection_version_id.to_owned();
        let collection = self
            .block_collection(&collection_version_id, record.collection_id.as_deref())
            .await?;
        let doc_id = DocID::from_string(&record.doc_id)
            .map_err(|error| MergeError::MergeFailed(format!("invalid doc_id: {error}")))?;
        let mut reads = super::block_reads::BlockReads::default();
        // The field merge may write the merged value, so the index update
        // starts from a read taken before it.
        let before = match collection.as_ref().filter(|collection| {
            collection.schema().chunk_of.is_some()
                || super::composite_fields::indexes_field(collection, &field_name)
        }) {
            Some(collection) => Some(
                reads
                    .document(collection, &datastore, record.doc_short_id, &doc_id)
                    .await
                    .map_err(MergeError::Database)?,
            ),
            None => None,
        };
        let result = self
            .merge_field_delta_in_txn(
                &mut datastore,
                &headstore,
                cid,
                delta,
                record.collection_id.as_deref(),
                &record.doc_id,
                record.doc_short_id,
                Some(parents),
                None,
                &mut reads,
                false,
            )
            .await?;
        if result.parked.is_some() {
            return Ok(false);
        }

        let set = reads
            .heads(&headstore, record.doc_short_id)
            .await
            .map_err(storage)?
            .clone();
        let mut write = storage::merge::head_set::Write::default();
        let head = HeadstoreDocKey::new(record.doc_short_id, &field_name, *cid);
        crate::block::heads::document::publish(
            &headstore,
            &set,
            &mut write,
            &head,
            record.priority,
            parents,
        )
        .await
        .map_err(|error| {
            let error = crate::error::storage_detail(&error);
            MergeError::Storage(error.to_string())
        })?;
        let note = collection
            .as_ref()
            .map(|collection| crate::sync_query::NoteTo {
                collection_root_id: collection.resolved_root_id(),
                requests: Some(&self.db.owed.requests),
            });
        crate::block::heads::document::commit(&headstore, record.doc_short_id, &write, note)
            .await
            .map_err(|error| {
                let error = crate::error::storage_detail(&error);
                MergeError::Storage(error.to_string())
            })?;

        if result.order.is_none() {
            reads.wrote_field(
                &field_name,
                result.value.as_ref().filter(|_| result.op.is_none()),
            );
        }
        if let (Some(collection), true) =
            (collection, result.value.is_some() || result.op.is_some())
        {
            let old = reads
                .document(&collection, &datastore, record.doc_short_id, &doc_id)
                .await
                .map_err(MergeError::Database)?;
            if let Some(old) = old {
                let mut doc = old.clone();
                if let Some(value) = result.value {
                    doc.set_unchecked(field_name.clone(), value);
                }
                if let Some(op) = result.op {
                    doc.edit(field_name.clone(), op)
                        .map_err(|error| MergeError::MergeFailed(error.to_string()))?;
                }
                if collection.schema().chunk_of.is_some() {
                    crate::chunk::guard::check_chunk_merge(
                        before.as_ref().and_then(Option::as_ref),
                        &doc,
                        *encrypted,
                        // Only a block the admitting composite merged as a first block
                        // may name the vector, as the direct merge allows.
                        record.first_block,
                    )
                    .map_err(|reason| MergeError::ChunkRejected(reason.to_string()))?;
                }
                let priorities: Option<RapidHashMap<_, _>> = result
                    .order
                    .map(|order| std::iter::once((field_name, order)).collect());
                collection
                    .save_with_datastore_priorities(
                        &datastore,
                        &doc,
                        record.doc_short_id,
                        priorities.as_ref(),
                    )
                    .await
                    .map_err(MergeError::Database)?;
                // A replayed block lands as an update of the document it changed.
                if result.applied {
                    crate::event::updates::record(
                        &systemstore,
                        collection.resolved_root_id(),
                        &record.doc_id,
                        record.doc_short_id,
                        &cid.to_string(),
                    )
                    .await
                    .map_err(MergeError::Database)?;
                }
                IndexManager::from_collection(
                    collection.resolved_root_id(),
                    collection.schema(),
                    collection.crdts(),
                )
                .map_err(index_error)?
                .with_drains(Some(&self.db.owed.requests))
                .for_replicated_writes()
                .on_document_update_merge(
                    &datastore,
                    &systemstore,
                    before.flatten().as_ref().unwrap_or(&old),
                    &doc,
                    record.doc_short_id,
                    collection.schema(),
                )
                .await
                .map_err(index_error)?;
                crate::document_projection::project_document(
                    &(datastore),
                    collection.name(),
                    &record.doc_id,
                )
                .await
                .map_err(|error| match error {
                    crate::Error::Storage(source) => storage(source),
                    other => MergeError::Database(other),
                })?;
            }
        }
        systemstore
            .delete(key)
            .await
            .map_err(|error| MergeError::Storage(error.to_string()))?;
        Ok(true)
    }
}

#[cfg(not(target_arch = "wasm32"))]
impl<S> crate::DB<S>
where
    S: Store + 'static,
{
    /// Merge, in the background, the blocks of the node's custom types that
    /// a build without them parked in this store; `None` with no custom
    /// type. Every build replays them, P2P or not.
    pub fn start_parked_replay(self: Arc<Self>) -> Option<crate::Background> {
        self.crdts().custom_names().next()?;
        let blockstore = blockstore::DefraBlockstore::new(Arc::clone(self.store()), true)
            .with_max_txn_retries(self.options().max_txn_retries())
            .placed_on(self.pool());
        Some(
            crate::merge::create_merge_handler(self, Arc::new(blockstore))
                .start_parked_replay()
                .into(),
        )
    }
}
