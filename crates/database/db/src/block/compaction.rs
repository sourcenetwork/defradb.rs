//! Bounded inspection of a proposed document history checkpoint.

use bytes::Bytes;
use cid::Cid;
use defra_core::{Block, BlockCidProfile, CrdtDelta};
use rapidhash::{HashMapExt, HashSetExt, RapidHashMap, RapidHashSet};

use crate::{database::DB, Error, Result};

/// Maximum work and output for a history inspection.
#[derive(Debug, Clone, Copy)]
pub struct SliceLimits {
    /// Maximum number of blocks returned.
    pub blocks: usize,
    /// Maximum aggregate size of the raw blocks returned.
    pub bytes: usize,
}

/// A snapshot of the causal blocks between a composite cut and prior boundaries.
#[derive(Debug)]
pub struct CompactionSlice {
    /// Raw DAG-CBOR blocks in parent-before-child order.
    pub blocks: Vec<(Cid, Bytes)>,
    /// Longest causal path in the exported segment, counted in blocks.
    pub depth: usize,
    /// Aggregate encoded bytes in the segment.
    pub bytes: usize,
}

impl DB {
    /// Export a proposed cut through the local database handle.
    ///
    /// The cut must be a composite block. Prior boundaries are exclusive and
    /// must all be reachable. The slice reports candidate history bytes;
    /// callers must check live heads and shared ownership before authorizing GC.
    /// Encrypted history is refused because its key material is served by a
    /// separate access-controlled protocol.
    pub async fn inspect_compaction_slice(
        &self,
        cut: Cid,
        previous: &[Cid],
        limits: SliceLimits,
    ) -> Result<CompactionSlice> {
        let transaction = self.new_txn(true).await?;
        inspect_slice(&transaction.blockstore()?, cut, previous, limits).await
    }

    /// Resolve missing links already covered by installed document checkpoints.
    pub async fn compacted_collection_links(
        &self,
        version_id: &str,
        missing: &[Cid],
    ) -> Result<Vec<Cid>> {
        let txn = self.new_txn(true).await?;
        let system = txn.systemstore()?;
        let Some(schema) = checkpoint_collection_schema(&system, version_id).await? else {
            return Ok(Vec::new());
        };
        let mut covered = Vec::new();
        for cid in missing {
            if compacted_document_block(&system, cid)
                .await?
                .is_some_and(|(doc, _)| doc.collection_short_id == schema.root_id)
            {
                covered.push(*cid);
            }
        }
        Ok(covered)
    }
}

pub(crate) async fn checkpoint_collection_schema(
    system: &crate::NamespaceView,
    version_id: &str,
) -> Result<Option<std::sync::Arc<schema::CollectionVersion>>> {
    crate::collection::loader::load_query_schema_by_version_id(system, version_id, None)
        .await
        .map_err(|error| Error::Other(error.to_string()))
}

fn cid_profile(cid: &Cid) -> BlockCidProfile {
    if cid.hash().code() == BlockCidProfile::Blake2s256.multihash_code() {
        BlockCidProfile::Blake2s256
    } else {
        BlockCidProfile::Sha2_256
    }
}

async fn inspect_slice(
    store: &crate::NamespaceView,
    cut: Cid,
    previous: &[Cid],
    limits: SliceLimits,
) -> Result<CompactionSlice> {
    inspect_slice_with_optional_boundaries(store, cut, previous, &[], limits, cid_profile(&cut))
        .await
}

async fn inspect_slice_with_optional_boundaries(
    store: &crate::NamespaceView,
    cut: Cid,
    previous: &[Cid],
    optional: &[Cid],
    limits: SliceLimits,
    profile: BlockCidProfile,
) -> Result<CompactionSlice> {
    if previous.contains(&cut) || previous.len() > limits.blocks {
        return Err(Error::Other("invalid compaction boundaries".into()));
    }
    let boundaries: RapidHashSet<_> = previous.iter().copied().collect();
    if boundaries.len() != previous.len() {
        return Err(Error::Other("duplicate compaction boundary".into()));
    }

    let optional: RapidHashSet<_> = optional.iter().copied().collect();
    if optional.contains(&cut) || boundaries.union(&optional).count() > limits.blocks {
        return Err(Error::Other("invalid compaction boundaries".into()));
    }

    let mut reached = RapidHashSet::new();
    let mut visited = RapidHashMap::new();
    let mut pending = vec![(cut, None::<(Bytes, Vec<Cid>)>)];
    let mut blocks = Vec::new();
    let mut bytes_left = limits.bytes;
    let mut admitted = 0usize;
    while let Some((cid, children)) = pending.pop() {
        if let Some((data, links)) = children {
            let depth = links.iter().map(|link| visited[link]).max().unwrap_or(0) + 1;
            visited.insert(cid, depth);
            blocks.push((cid, data));
            continue;
        }
        if visited.contains_key(&cid) {
            continue;
        }
        if boundaries.contains(&cid) || optional.contains(&cid) {
            if boundaries.contains(&cid) {
                reached.insert(cid);
            }
            visited.insert(cid, 0);
            continue;
        }
        if admitted == limits.blocks {
            return Err(Error::Other("compaction slice exceeds block limit".into()));
        }
        admitted += 1;
        let (data, block) =
            read_bounded_block_with_profile(store, &cid, &mut bytes_left, profile).await?;
        if cid == cut && !matches!(block.delta, CrdtDelta::Composite(_)) {
            return Err(Error::Other(
                "compaction cut must be a composite block".into(),
            ));
        }
        if block.encryption.is_some() {
            return Err(Error::Other(
                "encrypted compaction slices are unsupported".into(),
            ));
        }
        let links = history_links(&block);
        if links.len() > limits.blocks {
            return Err(Error::Other("compaction slice exceeds link limit".into()));
        }
        pending.push((cid, Some((data, links.clone()))));
        pending.extend(links.into_iter().rev().map(|link| (link, None)));
    }
    if reached != boundaries {
        return Err(Error::Other("unreachable compaction boundary".into()));
    }
    Ok(CompactionSlice {
        depth: visited[&cut],
        blocks,
        bytes: limits.bytes - bytes_left,
    })
}

/// Follow retained branches, skipping just the cut's history parents.
async fn retained_blocks(
    store: &crate::NamespaceView,
    cut: Cid,
    roots: &[Cid],
    limits: SliceLimits,
) -> Result<RapidHashSet<Cid>> {
    retained_history(store, cut, roots, limits, None).await
}

struct CollectionRetention<'a> {
    system: &'a crate::NamespaceView,
    root_id: u32,
    version: &'a str,
    replaceable: &'a RapidHashSet<Cid>,
}

async fn retained_history(
    store: &crate::NamespaceView,
    cut: Cid,
    roots: &[Cid],
    limits: SliceLimits,
    collection: Option<CollectionRetention<'_>>,
) -> Result<RapidHashSet<Cid>> {
    let mut retained = RapidHashSet::new();
    let mut pending = Vec::new();
    let mut budget = limits.bytes;
    for &cid in roots {
        enqueue_retained(&mut pending, &mut retained, cid, limits.blocks)?;
    }
    while let Some(cid) = pending.pop() {
        let Some((_, mut block)) =
            find_bounded_block(store, &cid, &mut budget, cid_profile(&cid)).await?
        else {
            if let Some(scope) = &collection {
                if compacted_document_block(scope.system, &cid)
                    .await?
                    .is_some_and(|(doc, _)| doc.collection_short_id == scope.root_id)
                {
                    continue;
                }
            }
            return Err(Error::Other(format!("missing compaction block {cid}")));
        };
        if cid == cut {
            block.heads = None;
        }
        if let (Some(scope), CrdtDelta::Collection(delta), Some(links)) =
            (&collection, &block.delta, &mut block.links)
        {
            if delta.collection_version_id == scope.version {
                links.retain(|link| !scope.replaceable.contains(&link.link));
            }
        }
        for link in history_links(&block) {
            enqueue_retained(&mut pending, &mut retained, link, limits.blocks)?;
        }
    }
    Ok(retained)
}

/// Links that belong to retained history. An LWW field block carries its own
/// value, so its predecessor heads are replaced by the certified snapshot and
/// are not retained or inspected as history.
pub(super) fn history_links(block: &Block) -> Vec<Cid> {
    let mut links = Vec::new();
    if !matches!(&block.delta, CrdtDelta::Lww(_)) {
        links.extend(block.heads.iter().flatten().copied());
    }
    links.extend(block.links.iter().flatten().map(|link| link.link));
    links
}

/// Every advertised collection branch must be able to lead a fresh peer to the
/// certified document cut. An old wrapper can then stand on its witness.
async fn collection_roots_reach_cut(
    store: &crate::NamespaceView,
    roots: &[Cid],
    cut: Cid,
    version: &str,
    limits: SliceLimits,
) -> Result<bool> {
    let mut pending = Vec::new();
    let mut visited = RapidHashSet::new();
    let mut children: RapidHashMap<Cid, Vec<Cid>> = RapidHashMap::new();
    let mut reached = RapidHashSet::new();
    let mut budget = limits.bytes;
    for &root in roots {
        enqueue_retained(&mut pending, &mut visited, root, limits.blocks)?;
    }
    while let Some(cid) = pending.pop() {
        let (_, block) = read_bounded_block(store, &cid, &mut budget).await?;
        let CrdtDelta::Collection(payload) = block.delta else {
            return Ok(false);
        };
        if payload.collection_version_id != version {
            return Ok(false);
        }
        if block.links.iter().flatten().any(|link| link.link == cut) {
            reached.insert(cid);
            continue;
        }
        for parent in block.heads.into_iter().flatten() {
            children.entry(parent).or_default().push(cid);
            enqueue_retained(&mut pending, &mut visited, parent, limits.blocks)?;
        }
    }
    pending.extend(reached.iter().copied());
    while let Some(cid) = pending.pop() {
        for child in children.remove(&cid).unwrap_or_default() {
            if reached.insert(child) {
                pending.push(child);
            }
        }
    }
    Ok(roots.iter().all(|cid| reached.contains(cid)))
}

/// A cut may retire history only when it is on every live composite branch.
async fn is_common_composite_cut(
    store: &crate::NamespaceView,
    cut: Cid,
    roots: &[Cid],
    limits: SliceLimits,
) -> Result<bool> {
    let mut visited = RapidHashSet::new();
    let mut pending = Vec::new();
    let mut children: RapidHashMap<Cid, Vec<Cid>> = RapidHashMap::new();
    let mut budget = limits.bytes;
    for &root in roots {
        enqueue_retained(&mut pending, &mut visited, root, limits.blocks)?;
    }
    while let Some(cid) = pending.pop() {
        let (_, block) = read_bounded_block(store, &cid, &mut budget).await?;
        if !matches!(block.delta, CrdtDelta::Composite(_)) {
            return Err(Error::Serialization(
                "non-composite block in document ancestry".into(),
            ));
        }
        if cid == cut {
            continue;
        }
        for parent in block.heads.into_iter().flatten() {
            children.entry(parent).or_default().push(cid);
            enqueue_retained(&mut pending, &mut visited, parent, limits.blocks)?;
        }
    }
    let mut descendants = RapidHashSet::new();
    descendants.insert(cut);
    pending.push(cut);
    while let Some(cid) = pending.pop() {
        for child in children.remove(&cid).unwrap_or_default() {
            if descendants.insert(child) {
                pending.push(child);
            }
        }
    }
    Ok(!roots.is_empty() && roots.iter().all(|cid| descendants.contains(cid)))
}

async fn read_bounded_block(
    store: &crate::NamespaceView,
    cid: &Cid,
    bytes_left: &mut usize,
) -> Result<(Bytes, Block)> {
    read_bounded_block_with_profile(store, cid, bytes_left, cid_profile(cid)).await
}

async fn read_bounded_block_with_profile(
    store: &crate::NamespaceView,
    cid: &Cid,
    bytes_left: &mut usize,
    profile: BlockCidProfile,
) -> Result<(Bytes, Block)> {
    find_bounded_block(store, cid, bytes_left, profile)
        .await?
        .ok_or_else(|| Error::Other(format!("missing compaction block {cid}")))
}

async fn find_bounded_block(
    store: &crate::NamespaceView,
    cid: &Cid,
    bytes_left: &mut usize,
    profile: BlockCidProfile,
) -> Result<Option<(Bytes, Block)>> {
    let key = cid.to_bytes();
    let Some(size) = store.get_size(&key).await? else {
        return Ok(None);
    };
    if size > *bytes_left {
        return Err(Error::Other("compaction history exceeds byte limit".into()));
    }
    let data = store
        .get(&key)
        .await?
        .ok_or_else(|| Error::Other(format!("missing compaction block {cid}")))?;
    *bytes_left = bytes_left
        .checked_sub(data.len())
        .ok_or_else(|| Error::Other("compaction history exceeds byte limit".into()))?;
    if cid_profile(cid) != profile {
        return Err(Error::Serialization(
            "compaction history mixes CID profiles".into(),
        ));
    }
    blockstore::verify_replication_block_cid(cid, &data)
        .map_err(|error| Error::Serialization(error.to_string()))?;
    let block =
        Block::from_dag_cbor(&data).map_err(|error| Error::Serialization(error.to_string()))?;
    Ok(Some((data, block)))
}

fn enqueue_retained(
    pending: &mut Vec<Cid>,
    retained: &mut RapidHashSet<Cid>,
    cid: Cid,
    limit: usize,
) -> Result<()> {
    if retained.insert(cid) {
        if retained.len() > limit {
            return Err(Error::Other("retained history exceeds block limit".into()));
        }
        pending.push(cid);
    }
    Ok(())
}

/// The cut that replaced a missing commit for this document, if one is recorded.
pub(crate) async fn compacted_at(
    system: &crate::NamespaceView,
    doc_short_id: u64,
    missing: &Cid,
) -> Result<Option<Cid>> {
    system
        .get(&removed_key(doc_short_id, missing))
        .await?
        .map(|bytes| {
            Cid::try_from(bytes.as_ref()).map_err(|error| Error::Serialization(error.to_string()))
        })
        .transpose()
}

/// Read the exact compaction boundary of a singly owned CID.
pub(crate) async fn compacted_document_block(
    system: &crate::NamespaceView,
    missing: &Cid,
) -> Result<Option<(storage::keys::doc_id_index::DocRef, Cid)>> {
    use crate::docid::map;

    let owners = map::get_doc_ids_for_block(system, &missing.to_string()).await?;
    let [doc_id] = owners.as_slice() else {
        return Ok(None);
    };
    let Some(doc) = map::get_doc_ref(system, doc_id).await? else {
        return Ok(None);
    };
    Ok(compacted_at(system, doc.doc_short_id, missing)
        .await?
        .map(|cut| (doc, cut)))
}

fn removed_key(doc_short_id: u64, missing: &Cid) -> Vec<u8> {
    let mut key = b"/compaction/removed/v1/".to_vec();
    key.extend(doc_short_id.to_be_bytes());
    key.extend(missing.to_bytes());
    key
}

mod checkpoint;

pub use checkpoint::{
    checkpoint_digest, history_root, Checkpoint, CheckpointEvidence, CheckpointNoticeEvidence,
    CheckpointStore, CheckpointVerifier, CompactionAuthority, HistoryWitness,
};

mod history_snapshot;
mod snapshot;
pub(crate) use snapshot::active_lww_snapshot;

pub use snapshot::{
    LwwCheckpointField, LwwCheckpointHead, LwwCheckpointSnapshot, LwwRestoreAccess, ProvenLwwField,
};

mod watermark;
pub(crate) use watermark::{
    document_for_retired_deletion, retired_deletion_checkpoint, retired_document_cut,
};
pub use watermark::{CollectionTombstoneWatermark, FinalizedTombstone};

mod hybrid;
pub use hybrid::HybridCheckpointVerifier;
