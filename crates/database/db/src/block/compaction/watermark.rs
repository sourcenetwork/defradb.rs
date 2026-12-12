use cid::Cid;
use rapidhash::{HashSetExt, RapidHashSet};
use serde::{Deserialize, Serialize};
use storage::corekv::{IterOptions, Store};

use super::{
    checkpoint_digest, Checkpoint, CheckpointEvidence, CheckpointStore, CheckpointVerifier,
};
use crate::{block::heads::document as document_heads, docid::map, Error, NamespaceView, Result};

const FORMAT: &str = "defradb/collection-tombstone-watermark/v1";
const MAX_TOMBSTONES: usize = 512;
const MAX_COVERED_HEADS: usize = 64;

/// A finalized collection epoch and the exact deletion heads it retires.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CollectionTombstoneWatermark {
    pub collection_id: String,
    pub epoch: u64,
    /// Commitment to the prior certified watermark, absent at the first epoch.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub predecessor: Option<[u8; 32]>,
    pub tombstones: Vec<FinalizedTombstone>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FinalizedTombstone {
    pub document_id: String,
    pub deleted_head: Cid,
    /// Composite ancestors that the authority certifies as superseded by
    /// this deletion. A stale replica may retire only fully covered history.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub covered_heads: Vec<Cid>,
}

impl CollectionTombstoneWatermark {
    /// Compute the predecessor commitment for the next watermark.
    pub fn checkpoint_link(checkpoint: &Checkpoint) -> [u8; 32] {
        checkpoint_digest(
            b"defradb/collection-watermark-link/v1",
            &checkpoint.cut,
            &checkpoint.previous,
            &checkpoint.history_root,
            &checkpoint.state_summary,
        )
    }

    /// Encode the watermark as the authority's checkpoint state summary.
    pub fn encode(&self) -> Result<Vec<u8>> {
        self.validate()?;
        let mut bytes = Vec::new();
        ciborium::into_writer(&(FORMAT, self), &mut bytes)
            .map_err(|error| Error::Serialization(error.to_string()))?;
        Ok(bytes)
    }

    fn from_checkpoint(checkpoint: &Checkpoint) -> Result<Self> {
        if !matches!(
            checkpoint.evidence,
            CheckpointEvidence::AuthoritySigned(_) | CheckpointEvidence::Hybrid { .. }
        ) {
            return Err(Error::Other(
                "a tombstone watermark requires authority finality".into(),
            ));
        }
        let mut bytes = checkpoint.state_summary.as_slice();
        if bytes.len() > p2p::sync::car::CAR_MAX_CHECKPOINT_BYTES {
            return Err(Error::Other(
                "tombstone watermark exceeds the checkpoint byte limit".into(),
            ));
        }
        let (format, watermark): (String, Self) = ciborium::from_reader(&mut bytes)
            .map_err(|error| Error::Serialization(error.to_string()))?;
        if format != FORMAT || !bytes.is_empty() {
            return Err(Error::Serialization(
                "invalid tombstone watermark format".into(),
            ));
        }
        watermark.validate()?;
        if !watermark
            .tombstones
            .iter()
            .any(|entry| entry.deleted_head == checkpoint.cut)
        {
            return Err(Error::Other(
                "the checkpoint cut is not a certified deletion head".into(),
            ));
        }
        Ok(watermark)
    }

    fn validate(&self) -> Result<()> {
        if self.collection_id.is_empty()
            || self.epoch == 0
            || self.tombstones.is_empty()
            || self.tombstones.len() > MAX_TOMBSTONES
            || self
                .tombstones
                .windows(2)
                .any(|pair| pair[0].document_id >= pair[1].document_id)
        {
            return Err(Error::Other(
                "invalid collection tombstone watermark".into(),
            ));
        }
        for entry in &self.tombstones {
            if entry.covered_heads.len() > MAX_COVERED_HEADS
                || entry
                    .covered_heads
                    .binary_search(&entry.deleted_head)
                    .is_ok()
                || entry
                    .covered_heads
                    .windows(2)
                    .any(|pair| pair[0] >= pair[1])
            {
                return Err(Error::Other(
                    "invalid certified tombstone ancestor set".into(),
                ));
            }
            let doc_id = document::DocID::from_string(&entry.document_id)
                .map_err(|error| Error::InvalidDocument(error.to_string()))?;
            if doc_id.to_string() != entry.document_id {
                return Err(Error::InvalidDocument(
                    "noncanonical tombstone document ID".into(),
                ));
            }
        }
        Ok(())
    }
}

impl<S> crate::DB<S>
where
    S: Store,
{
    /// Prepare a watermark entry from a locally stored deletion. Every
    /// requested covered head must be a retained composite ancestor.
    pub async fn prepare_finalized_tombstone(
        &self,
        collection_name: &str,
        document_id: &document::DocID,
        covered_heads: &[Cid],
        limits: super::SliceLimits,
    ) -> Result<FinalizedTombstone> {
        if covered_heads.len() > MAX_COVERED_HEADS {
            return Err(Error::Other("too many tombstone ancestors".into()));
        }
        let collection = self
            .get_collection(collection_name)?
            .ok_or_else(|| Error::CollectionNotFound(collection_name.to_owned()))?;
        let txn = self.new_txn(true).await?;
        let system = txn.systemstore()?;
        let Some((short_id, canonical)) = collection
            .resolve_doc_identity(&system, document_id)
            .await?
        else {
            return Err(Error::InvalidDocument("unknown tombstone document".into()));
        };
        if &canonical != document_id || !collection.is_deleted(&txn.datastore()?, short_id).await? {
            return Err(Error::InvalidDocument(
                "expected a canonical tombstone".into(),
            ));
        }
        let heads = super::checkpoint::read_validated_heads(
            &txn.headstore()?,
            &document_heads::set_key(short_id),
        )
        .await?;
        let mut composites = heads.live().filter_map(|(name, _)| {
            document_heads::parse_name(name).and_then(|(field, cid)| (field == "C").then_some(cid))
        });
        let deleted_head = composites
            .next()
            .filter(|_| composites.next().is_none())
            .ok_or_else(|| Error::Other("expected a single deletion head".into()))?;
        let mut covered_heads = covered_heads.to_vec();
        covered_heads.sort_unstable();
        if covered_heads.binary_search(&deleted_head).is_ok()
            || covered_heads.windows(2).any(|pair| pair[0] == pair[1])
        {
            return Err(Error::Other(
                "invalid certified tombstone ancestor set".into(),
            ));
        }

        let store = txn.blockstore()?;
        let mut remaining: RapidHashSet<_> = covered_heads.iter().copied().collect();
        let mut visited = RapidHashSet::new();
        let mut pending = vec![deleted_head];
        let mut bytes = limits.bytes;
        while let Some(cid) = pending.pop() {
            if !visited.insert(cid) {
                continue;
            }
            if visited.len() > limits.blocks {
                return Err(Error::Other(
                    "tombstone ancestry exceeds block limit".into(),
                ));
            }
            let (_, block) = super::read_bounded_block(&store, &cid, &mut bytes).await?;
            let defra_core::CrdtDelta::Composite(delta) = block.delta else {
                return Err(Error::Serialization(
                    "non-composite tombstone ancestry".into(),
                ));
            };
            if cid == deleted_head && delta.status != 2 {
                return Err(Error::Other(
                    "tombstone head does not contain a deletion".into(),
                ));
            }
            remaining.remove(&cid);
            if remaining.is_empty() {
                return Ok(FinalizedTombstone {
                    document_id: canonical.to_string(),
                    deleted_head,
                    covered_heads,
                });
            }
            let parents = block.heads.unwrap_or_default();
            if parents.len() > limits.blocks.saturating_sub(pending.len()) {
                return Err(Error::Other("tombstone ancestry exceeds link limit".into()));
            }
            pending.extend(parents);
        }
        Err(Error::Other(
            "requested heads are outside tombstone ancestry".into(),
        ))
    }

    /// Keep documents that still require sync after applying certified watermarks.
    pub async fn retain_unretired_documents(
        &self,
        collection_id: &str,
        document_ids: &mut Vec<String>,
    ) -> Result<()> {
        let txn = self.new_txn(true).await?;
        let system = txn.systemstore()?;
        let mut retired = RapidHashSet::new();
        for id in document_ids.iter() {
            if read_retirement(&system, id)
                .await?
                .is_some_and(|record| record.collection_id == collection_id)
            {
                retired.insert(id.clone());
            }
        }
        document_ids.retain(|id| !retired.contains(id));
        Ok(())
    }
}

impl<S, V> CheckpointStore<'_, S, V>
where
    S: Store,
    V: CheckpointVerifier,
{
    /// Load the current verified watermark for delivery to another replica.
    pub async fn collection_watermark_checkpoint(
        &self,
        collection_id: &str,
    ) -> Result<Option<Checkpoint>> {
        let txn = self.db.new_txn(true).await?;
        let system = txn.systemstore()?;
        let Some(raw) = system.get(&watermark_key(collection_id)).await? else {
            return Ok(None);
        };
        self.decode_collection_watermark(collection_id, &raw)
            .map(|(checkpoint, _)| Some(checkpoint))
    }

    /// The latest installed epoch, or zero before the first watermark.
    pub async fn collection_watermark_epoch(&self, collection_id: &str) -> Result<u64> {
        let txn = self.db.new_txn(true).await?;
        let system = txn.systemstore()?;
        let Some(raw) = system.get(&watermark_key(collection_id)).await? else {
            return Ok(0);
        };
        self.decode_collection_watermark(collection_id, &raw)
            .map(|(_, watermark)| watermark.epoch)
    }

    /// Export a specific verified epoch so an offline replica can install
    /// missed watermark evidence before installing the current epoch.
    pub async fn collection_watermark_at_epoch(
        &self,
        collection_id: &str,
        epoch: u64,
    ) -> Result<Option<Checkpoint>> {
        let txn = self.db.new_txn(true).await?;
        let system = txn.systemstore()?;
        let Some(raw) = system
            .get(&watermark_epoch_key(collection_id, epoch))
            .await?
        else {
            return Ok(None);
        };
        let (checkpoint, watermark) = self.decode_collection_watermark(collection_id, &raw)?;
        if watermark.epoch != epoch {
            return Err(Error::Serialization(
                "stored watermark epoch mismatch".into(),
            ));
        }
        Ok(Some(checkpoint))
    }

    /// List up to 128 installed epochs after the replica's last known epoch.
    /// Epoch numbers can have gaps, so callers advance to the last returned epoch.
    pub async fn collection_watermark_epochs_after(
        &self,
        collection_id: &str,
        after: u64,
        limit: usize,
    ) -> Result<Vec<u64>> {
        if limit > 128 {
            return Err(Error::Other("watermark epoch page exceeds limit".into()));
        }
        let Some(start) = after.checked_add(1) else {
            return Ok(Vec::new());
        };
        let txn = self.db.new_txn(true).await?;
        let system = txn.systemstore()?;
        let prefix = watermark_epoch_prefix(collection_id);
        let mut keys = system
            .iterator(
                IterOptions::new()
                    .with_prefix(prefix.clone())
                    .with_start(watermark_epoch_key(collection_id, start))
                    .with_keys_only(true),
            )
            .await?;
        let mut epochs = Vec::with_capacity(limit);
        while epochs.len() < limit {
            let Some(pair) = keys.next().await? else {
                break;
            };
            let epoch = pair.key[prefix.len()..]
                .try_into()
                .map_err(|_| Error::Serialization("invalid watermark epoch key".into()))?;
            epochs.push(u64::from_be_bytes(epoch));
        }
        keys.close().await?;
        Ok(epochs)
    }

    fn decode_collection_watermark(
        &self,
        collection_id: &str,
        mut bytes: &[u8],
    ) -> Result<(Checkpoint, CollectionTombstoneWatermark)> {
        if bytes.len() > p2p::sync::car::CAR_MAX_CHECKPOINT_BYTES {
            return Err(Error::Other(
                "tombstone evidence exceeds the checkpoint byte limit".into(),
            ));
        }
        let checkpoint: Checkpoint = ciborium::from_reader(&mut bytes)
            .map_err(|error| Error::Serialization(error.to_string()))?;
        let watermark = CollectionTombstoneWatermark::from_checkpoint(&checkpoint)?;
        if !bytes.is_empty() || watermark.collection_id != collection_id {
            return Err(Error::Other("invalid stored tombstone watermark".into()));
        }
        self.verifier.verify(&checkpoint)?;
        Ok((checkpoint, watermark))
    }

    /// Record finalized tombstone eligibility. Reapplying the same evidence
    /// is safe after an uncertain commit.
    pub async fn install_collection_watermark(
        &self,
        collection_id: &str,
        checkpoint: &Checkpoint,
    ) -> Result<CollectionTombstoneWatermark> {
        let watermark = CollectionTombstoneWatermark::from_checkpoint(checkpoint)?;
        if watermark.collection_id != collection_id {
            return Err(Error::Other(
                "tombstone watermark belongs to another collection".into(),
            ));
        }
        self.verifier.verify(checkpoint)?;
        let txn = self.db.new_txn(false).await?;
        let system = txn.systemstore()?;
        let key = watermark_key(collection_id);
        let predecessor = if let Some(current) = system.get(&key).await? {
            let (current, previous) = self.decode_collection_watermark(collection_id, &current)?;
            if checkpoint == &current {
                return Ok(watermark);
            }
            if previous.epoch >= watermark.epoch {
                return Err(Error::Other(
                    "tombstone watermark must advance the collection epoch".into(),
                ));
            }
            Some(CollectionTombstoneWatermark::checkpoint_link(&current))
        } else {
            None
        };
        if watermark.predecessor != predecessor {
            return Err(Error::Other(
                "tombstone watermark must extend the installed predecessor".into(),
            ));
        }
        let mut bytes = Vec::new();
        ciborium::into_writer(checkpoint, &mut bytes)
            .map_err(|error| Error::Serialization(error.to_string()))?;
        if bytes.len() > p2p::sync::car::CAR_MAX_CHECKPOINT_BYTES {
            return Err(Error::Other(
                "tombstone evidence exceeds the checkpoint byte limit".into(),
            ));
        }
        for entry in &watermark.tombstones {
            if map::get_doc_ref(&system, &entry.document_id)
                .await?
                .is_some()
            {
                system
                    .set(
                        &tombstone_epoch_key(collection_id, &entry.document_id),
                        &watermark.epoch.to_be_bytes(),
                    )
                    .await?;
            } else if retired_document_cut(&system, &entry.document_id)
                .await?
                .is_none()
            {
                index_retired_deletion(&system, collection_id, entry).await?;
                record_retirement(
                    &system,
                    &entry.document_id,
                    collection_id,
                    entry.deleted_head,
                    checkpoint.cut,
                )
                .await?;
            }
        }
        system
            .set(&watermark_epoch_key(collection_id, watermark.epoch), &bytes)
            .await?;
        system.set(&key, &bytes).await?;
        drop(system);
        txn.commit().await?;
        Ok(watermark)
    }

    /// Evict rows whose current heads are covered by the certified deletion.
    /// Keep only replay fences for their public identifiers, including aliases.
    pub async fn evict_finalized_tombstones(&self, collection_name: &str) -> Result<usize> {
        self.evict_watermark_tombstones(collection_name, None, None)
            .await
    }

    /// Revisit a certified epoch after its deletions have arrived locally.
    pub async fn evict_tombstones_at_epoch(
        &self,
        collection_name: &str,
        epoch: u64,
    ) -> Result<usize> {
        self.evict_watermark_tombstones(collection_name, Some(epoch), None)
            .await
    }

    /// Reconcile the requested canonical IDs against their installed
    /// watermarks, including entries from earlier epochs.
    pub async fn reconcile_requested_tombstones(
        &self,
        collection_name: &str,
        requested: &[String],
    ) -> Result<usize> {
        let collection = self
            .db
            .get_collection(collection_name)?
            .ok_or_else(|| Error::CollectionNotFound(collection_name.to_owned()))?;
        let txn = self.db.new_txn(true).await?;
        let system = txn.systemstore()?;
        let mut by_epoch = std::collections::BTreeMap::<u64, RapidHashSet<&str>>::new();
        for id in requested {
            if let Some(raw) = system
                .get(&tombstone_epoch_key(collection.collection_id(), id))
                .await?
            {
                let epoch =
                    u64::from_be_bytes(raw.as_ref().try_into().map_err(|_| {
                        Error::Serialization("invalid pending tombstone epoch".into())
                    })?);
                by_epoch.entry(epoch).or_default().insert(id);
            }
        }
        drop((system, txn));
        let mut removed = 0;
        for (epoch, ids) in by_epoch {
            removed += self
                .evict_watermark_tombstones(collection_name, Some(epoch), Some(&ids))
                .await?;
        }
        Ok(removed)
    }

    async fn evict_watermark_tombstones(
        &self,
        collection_name: &str,
        epoch: Option<u64>,
        requested: Option<&RapidHashSet<&str>>,
    ) -> Result<usize> {
        use super::checkpoint::{pending_merge_roots, read_validated_heads};
        use crate::collection::ops::purge::AcpObjects;

        let collection = self
            .db
            .get_collection(collection_name)?
            .ok_or_else(|| Error::CollectionNotFound(collection_name.to_owned()))?;
        let txn = self.db.new_txn(false).await?;
        txn.validate_collection_for_write(&collection).await?;
        let system = txn.systemstore()?;
        let key = match epoch {
            Some(epoch) => watermark_epoch_key(collection.collection_id(), epoch),
            None => watermark_key(collection.collection_id()),
        };
        let Some(raw) = system.get(&key).await? else {
            return Ok(0);
        };
        let (checkpoint, watermark) =
            self.decode_collection_watermark(collection.collection_id(), &raw)?;
        if epoch.is_some_and(|epoch| watermark.epoch != epoch) {
            return Err(Error::Serialization(
                "stored watermark epoch mismatch".into(),
            ));
        }
        if self
            .db
            .effective_policy_for_version(collection.schema())?
            .is_some()
            || collection.schema().policy_cid.is_some()
        {
            return Err(Error::Other(
                "automatic retirement requires a public collection".into(),
            ));
        }
        if collection.schema().is_branchable
            || !crate::chunk::purge::collections(&txn, &collection)
                .await?
                .is_empty()
        {
            return Err(Error::Other("collection retains dependent history".into()));
        }

        let blocks = txn.blockstore()?;
        // A pending merge can hold still-unattributed links into the history
        // about to be removed. Let that work settle before purging.
        pending_merge_roots(&blocks, 0).await?;
        let datastore = txn.datastore()?;
        let heads = txn.headstore()?;
        let mut selected = Vec::new();
        let mut budget = p2p::sync::car::CAR_MAX_REPLY_BYTES;
        for entry in watermark.tombstones {
            if requested.is_some_and(|ids| !ids.contains(entry.document_id.as_str())) {
                continue;
            }
            let doc_id = document::DocID::from_string(&entry.document_id)
                .map_err(|error| Error::InvalidDocument(error.to_string()))?;
            let Some((short_id, canonical)) =
                collection.resolve_doc_identity(&system, &doc_id).await?
            else {
                continue;
            };
            if canonical != doc_id {
                continue;
            }
            let state = read_validated_heads(&heads, &document_heads::set_key(short_id)).await?;
            let mut composite_heads = state.live().filter_map(|(name, _)| {
                document_heads::parse_name(name)
                    .and_then(|(field, cid)| (field == "C").then_some(cid))
            });
            let Some(first_head) = composite_heads.next() else {
                continue;
            };
            let mut has_deletion = false;
            let covered = std::iter::once(first_head)
                .chain(composite_heads)
                .all(|cid| {
                    if cid == entry.deleted_head {
                        has_deletion = true;
                        return true;
                    }
                    entry.covered_heads.binary_search(&cid).is_ok()
                });
            if !covered {
                continue;
            }
            if has_deletion {
                if !collection.is_deleted(&datastore, short_id).await? {
                    continue;
                }
                let (_, block) =
                    super::read_bounded_block(&blocks, &entry.deleted_head, &mut budget).await?;
                if !matches!(block.delta, defra_core::CrdtDelta::Composite(payload) if payload.status == 2)
                {
                    return Err(Error::Other(
                        "certified deletion head does not contain a deletion".into(),
                    ));
                }
            }
            index_retired_deletion(&system, collection.collection_id(), &entry).await?;
            let mut aliases = map::get_doc_id_aliases(&system, short_id).await?;
            if !aliases.contains(&entry.document_id) {
                aliases.push(entry.document_id);
            }
            for alias in aliases {
                if retired_document_cut(&system, &alias).await?.is_some() {
                    return Err(Error::Other(
                        "live mapping for a retired document identifier".into(),
                    ));
                }
                record_retirement(
                    &system,
                    &alias,
                    collection.collection_id(),
                    entry.deleted_head,
                    checkpoint.cut,
                )
                .await?;
            }
            system
                .delete(&tombstone_epoch_key(
                    collection.collection_id(),
                    &doc_id.to_string(),
                ))
                .await?;
            selected.push(doc_id);
        }
        drop((blocks, datastore, heads, system));
        if selected.is_empty() {
            return Ok(0);
        }
        let removed = self
            .db
            .purge_documents(&txn, &collection, &selected, AcpObjects::Keep)
            .await?;
        txn.commit().await?;
        Ok(removed)
    }
}

fn watermark_key(collection_id: &str) -> Vec<u8> {
    let mut key = b"/compaction/collection-watermark/v1/".to_vec();
    key.extend_from_slice(collection_id.as_bytes());
    key
}

fn tombstone_epoch_key(collection_id: &str, doc_id: &str) -> Vec<u8> {
    let mut key = b"/compaction/pending-tombstone/v1/".to_vec();
    key.extend_from_slice(&(collection_id.len() as u64).to_be_bytes());
    key.extend_from_slice(collection_id.as_bytes());
    key.extend_from_slice(doc_id.as_bytes());
    key
}

fn watermark_epoch_prefix(collection_id: &str) -> Vec<u8> {
    let mut key = b"/compaction/collection-watermark-epoch/v1/".to_vec();
    key.extend_from_slice(&(collection_id.len() as u64).to_be_bytes());
    key.extend_from_slice(collection_id.as_bytes());
    key
}

fn watermark_epoch_key(collection_id: &str, epoch: u64) -> Vec<u8> {
    let mut key = watermark_epoch_prefix(collection_id);
    key.extend_from_slice(&epoch.to_be_bytes());
    key
}

pub(crate) async fn retired_document_cut(
    system: &NamespaceView,
    doc_id: &str,
) -> Result<Option<Cid>> {
    Ok(read_retirement(system, doc_id)
        .await?
        .map(|record| record.checkpoint))
}

pub(crate) async fn retired_deletion_checkpoint(
    system: &NamespaceView,
    doc_id: &str,
    collection_id: &str,
    deletion: &Cid,
) -> Result<Option<Cid>> {
    Ok(read_retirement(system, doc_id)
        .await?
        .filter(|record| record.collection_id == collection_id && &record.deletion == deletion)
        .map(|record| record.checkpoint))
}

pub(crate) async fn document_for_retired_deletion(
    system: &NamespaceView,
    collection_id: &str,
    deletion: &Cid,
) -> Result<Option<String>> {
    system
        .get(&retired_deletion_key(collection_id, deletion))
        .await?
        .filter(|value| !value.is_empty())
        .map(|value| {
            std::str::from_utf8(&value)
                .map(str::to_owned)
                .map_err(|error| Error::Serialization(error.to_string()))
        })
        .transpose()
}

async fn index_retired_deletion(
    system: &NamespaceView,
    collection_id: &str,
    tombstone: &FinalizedTombstone,
) -> Result<()> {
    let key = retired_deletion_key(collection_id, &tombstone.deleted_head);
    let doc_id = tombstone.document_id.as_bytes();
    match system.get(&key).await? {
        None => system.set(&key, doc_id).await?,
        Some(value) if !value.is_empty() && value.as_ref() != doc_id => {
            system.set(&key, &[]).await?;
        }
        Some(_) => {}
    }
    Ok(())
}

fn retired_deletion_key(collection_id: &str, deletion: &Cid) -> Vec<u8> {
    let mut key = b"/compaction/retired-deletion/v1/".to_vec();
    key.extend_from_slice(&(collection_id.len() as u64).to_be_bytes());
    key.extend_from_slice(collection_id.as_bytes());
    key.extend_from_slice(&deletion.to_bytes());
    key
}

#[derive(Serialize, Deserialize)]
struct Retirement {
    collection_id: String,
    deletion: Cid,
    checkpoint: Cid,
}

async fn record_retirement(
    system: &NamespaceView,
    doc_id: &str,
    collection_id: &str,
    deletion: Cid,
    checkpoint: Cid,
) -> Result<()> {
    let mut bytes = Vec::new();
    ciborium::into_writer(
        &Retirement {
            collection_id: collection_id.to_owned(),
            deletion,
            checkpoint,
        },
        &mut bytes,
    )
    .map_err(|error| Error::Serialization(error.to_string()))?;
    system.set(&retired_key(doc_id), &bytes).await?;
    Ok(())
}

async fn read_retirement(system: &NamespaceView, doc_id: &str) -> Result<Option<Retirement>> {
    system
        .get(&retired_key(doc_id))
        .await?
        .map(|raw| {
            ciborium::from_reader(raw.as_ref())
                .map_err(|error| Error::Serialization(error.to_string()))
        })
        .transpose()
}

fn retired_key(doc_id: &str) -> Vec<u8> {
    let mut key = b"/compaction/retired/v1/".to_vec();
    key.extend_from_slice(doc_id.as_bytes());
    key
}
