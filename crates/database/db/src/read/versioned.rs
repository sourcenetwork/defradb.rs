//! Versioned document fetcher for CID-based time-travel queries.
//!
//! This module reconstructs documents at specific historical versions by:
//! 1. Walking the merkle DAG backwards from target CID to genesis
//! 2. Collecting all blocks in the path
//! 3. Replaying CRDT deltas forward to reconstruct document state

use cid::Cid;
use crdt::stored::{StoredField, ValueKind};
use crdt::{CausalBlock, FieldCrdtError, JsonField, TaggedBlock};
use defra_core::block::{Block, CrdtDelta, Encryption, FieldDelta};
use document::Document;
use query::fetcher::AnchoredDocument;
use rapidhash::{HashMapExt, HashSetExt, RapidHashMap, RapidHashSet};
use schema::{CType, CollectionVersion, FieldDescription, FieldKind, ScalarKind};
use std::collections::VecDeque;
use std::str::FromStr;
use std::sync::Arc;
use storage::corekv::IterOptions;
use storage::keys::doc_id_index::decode_doc_short_id;
use storage::keys::{DELETED_KEY_PREFIX, DOC_KEY_PREFIX};

use crate::block::compaction::{active_lww_snapshot, LwwCheckpointSnapshot};
use crate::error::{Error, Result};
use crate::txn::{DbTxn, LentTxn};

const BLOCK_NOT_FOUND: &str =
    "seek failed: (version fetcher) failed to get block in blockstore: ipld: could not find";

/// Fetcher for reconstructing documents at specific historical versions.
///
/// Given a CID, this fetcher walks backwards through the merkle DAG,
/// collects all blocks from the target CID to genesis, then replays
/// the CRDT deltas in forward order to reconstruct the document state.
pub struct VersionedFetcher {
    /// The transaction it reads, when it has one; a fetcher without one only
    /// decrypts through a transaction it is given.
    txn: Option<LentTxn>,
    kms: Option<Arc<dyn kms::KmsService>>,
    caller_identity: Option<identity::Did>,
    prepared_inputs: Option<query::prepared::PreparedInputMemo>,
}

impl VersionedFetcher {
    /// Create a new versioned fetcher with a shared transaction
    pub fn new(txn: LentTxn) -> Self {
        Self {
            txn: Some(txn),
            kms: None,
            caller_identity: None,
            prepared_inputs: None,
        }
    }

    /// Create a versioned fetcher that resolves encrypted deltas through the KMS.
    pub fn with_kms(
        txn: Option<LentTxn>,
        kms: Option<Arc<dyn kms::KmsService>>,
        caller_identity: Option<identity::Did>,
    ) -> Self {
        Self {
            txn,
            kms,
            caller_identity,
            prepared_inputs: None,
        }
    }

    pub(crate) fn with_prepared_inputs(
        mut self,
        inputs: Option<query::prepared::PreparedInputMemo>,
    ) -> Self {
        self.prepared_inputs = inputs;
        self
    }

    /// Reconstruct a document at the specified CID.
    ///
    /// Returns the document state as it existed when the commit at `cid` was created.
    /// If `expected_doc_id` is provided, validates that the CID belongs to that document.
    pub async fn get_document_at_cid(
        &self,
        cid_str: &str,
        expected_doc_id: Option<&str>,
        collection: Arc<CollectionVersion>,
    ) -> Result<Document> {
        let docs = self
            .get_documents_at_cid(
                cid_str,
                expected_doc_id,
                Some(collection.resolved_root_id()),
                collection,
            )
            .await?;
        docs.into_iter().next().ok_or_else(|| {
            Error::Serialization("cid either does not exist or belong to document".to_string())
        })
    }

    /// Whether `cid_str` names a collection block, a state of a branchable
    /// collection's own history, rather than a document's block. An absent
    /// block is not a collection block: a read at it fails.
    pub async fn is_collection_cid(&self, cid_str: &str) -> Result<bool> {
        let txn = self.txn.as_deref().ok_or(Error::TxnNotActive)?;
        let cid = Self::parse_cid(cid_str)?;
        Ok(self
            .find_block(txn, &cid)
            .await?
            .is_some_and(|block| matches!(block.delta, CrdtDelta::Collection(_))))
    }

    /// Reconstruct documents at the specified CID.
    ///
    /// For document-level CIDs, returns a single document.
    /// For collection-level CIDs (branchable collections), walks the collection DAG
    /// and returns all documents visible at that collection state.
    ///
    /// `collection_short_id` gates membership: documents of another collection
    /// are dropped before ACP and reconstruction.
    pub async fn get_documents_at_cid(
        &self,
        cid_str: &str,
        expected_doc_id: Option<&str>,
        collection_short_id: Option<u32>,
        collection: Arc<CollectionVersion>,
    ) -> Result<Vec<Document>> {
        let txn = self.txn.as_deref().ok_or(Error::TxnNotActive)?;

        // Parse the CID
        let target_cid = Self::parse_cid(cid_str)?;

        // Load the target block first to validate and get doc info. A missing
        // target can still be one of this document's pruned commits: its
        // retained priority entry names it after the block is gone.
        let target_block = match self.find_block(txn, &target_cid).await? {
            Some(block) => block,
            None => {
                if let Some(doc_id) = self
                    .pruned_target(
                        txn,
                        &target_cid,
                        expected_doc_id,
                        collection_short_id,
                        &collection,
                    )
                    .await?
                {
                    return Err(Self::missing_history(txn, &doc_id, &target_cid).await?);
                }
                if collection.policy.is_none() && collection.policy_cid.is_none() {
                    use crate::block::compaction::{
                        document_for_retired_deletion, retired_deletion_checkpoint,
                    };
                    let system = txn.systemstore()?;
                    let doc_id = match expected_doc_id {
                        Some(id) => Some(id.to_owned()),
                        None => {
                            document_for_retired_deletion(
                                &system,
                                &collection.collection_id,
                                &target_cid,
                            )
                            .await?
                        }
                    };
                    if let Some(doc_id) = doc_id {
                        if let Some(checkpoint) = retired_deletion_checkpoint(
                            &system,
                            &doc_id,
                            &collection.collection_id,
                            &target_cid,
                        )
                        .await?
                        {
                            return Err(Error::HistoryCompacted {
                                doc_id,
                                checkpoint: checkpoint.to_string(),
                            });
                        }
                    }
                }
                return Err(Error::Serialization(BLOCK_NOT_FOUND.into()));
            }
        };

        // Check if this is a collection block (branchable collection CID)
        if matches!(&target_block.delta, CrdtDelta::Collection(_)) {
            let expected = match expected_doc_id {
                Some(expected) => Some(self.canonical_doc_id(txn, expected).await?),
                None => None,
            };
            return self
                .get_documents_at_collection_cid(
                    txn,
                    &target_cid,
                    &target_block,
                    collection_short_id,
                    expected,
                    collection,
                )
                .await;
        }

        // Regular document CID path
        let owners = self
            .resolve_doc_ids(txn, &target_cid, &target_block)
            .await?
            .ok_or_else(|| {
                Error::Serialization("cid either does not exist or belong to document".to_string())
            })?;
        let selected_owners = if let Some(expected) = expected_doc_id {
            let canonical_expected = self.canonical_doc_id(txn, expected).await?;
            if !owners.iter().any(|owner| owner == &canonical_expected) {
                return Err(Error::Serialization(
                    "cid either does not exist or belong to document".to_string(),
                ));
            }
            vec![canonical_expected]
        } else if owners.is_empty() {
            return Err(Error::Serialization(
                "cid either does not exist or belong to document".to_string(),
            ));
        } else {
            owners
        };

        // Membership gate, before ACP and the DAG walk.
        let mut members = Vec::with_capacity(selected_owners.len());
        for owner in selected_owners {
            if self.is_member(txn, collection_short_id, &owner).await? {
                members.push(owner);
            }
        }
        if members.is_empty() {
            return Ok(Vec::new());
        }

        let snapshot = match members.as_slice() {
            [doc_id] => active_lww_snapshot(txn, doc_id, &collection).await?,
            _ => None,
        };
        let cut = snapshot.as_ref().map(|snapshot| &snapshot.cut);
        let blocks = self
            .collect_blocks_to_genesis(txn, &target_cid, &target_block, &members, cut)
            .await?;
        let seed = snapshot
            .as_ref()
            .filter(|snapshot| blocks.contains_key(&snapshot.cut));

        // Sort blocks by priority (ascending) for forward replay
        let mut sorted_blocks: Vec<(Cid, Block)> = blocks.into_iter().collect();
        sorted_blocks.sort_by_key(|(_, block)| block.delta.priority());

        let mut documents = Vec::with_capacity(members.len());
        for doc_id in members {
            documents.push(replay_document(txn, &collection, &sorted_blocks, &doc_id, seed).await?);
        }
        Ok(documents)
    }

    /// Whether `doc_id` belongs to `collection_short_id` (`None` skips the gate).
    async fn is_member(
        &self,
        txn: &DbTxn,
        collection_short_id: Option<u32>,
        doc_id: &str,
    ) -> Result<bool> {
        let Some(col_short_id) = collection_short_id else {
            return Ok(true);
        };
        let systemstore = txn.systemstore()?;
        Ok(
            crate::docid::map::get_doc_short_id(&systemstore, col_short_id, doc_id)
                .await?
                .is_some(),
        )
    }

    /// Reconstruct documents from a collection-level CID.
    ///
    /// Walks the collection DAG backwards to find all document composite CIDs,
    /// then reconstructs each unique document at its latest version up to
    /// the target collection state.
    async fn get_documents_at_collection_cid(
        &self,
        txn: &DbTxn,
        start_cid: &Cid,
        start_block: &Block,
        collection_short_id: Option<u32>,
        expected_doc_id: Option<String>,
        collection: Arc<CollectionVersion>,
    ) -> Result<Vec<Document>> {
        // Walk the collection DAG backwards to find all document composite CIDs.
        // Each collection block links to one document composite block.
        // We track doc_id → (priority, composite_cid) keeping highest priority per doc.
        let mut doc_composites: RapidHashMap<String, (u64, Cid)> = RapidHashMap::new();
        let mut compacted = std::collections::BTreeMap::new();
        let system = txn.systemstore()?;
        let mut visited: RapidHashSet<Cid> = RapidHashSet::new();
        let mut queue: VecDeque<(Cid, Block)> = VecDeque::new();

        visited.insert(*start_cid);
        queue.push_back((*start_cid, start_block.clone()));

        while let Some((_col_cid, col_block)) = queue.pop_front() {
            // Extract document composite CID from collection block's links
            if let Some(ref links) = col_block.links {
                for link in links {
                    let doc_composite_cid = link.link;
                    // Load the document composite block to get its doc_id and priority
                    if let Ok(doc_block) = self.load_block(txn, &doc_composite_cid).await {
                        if let Some(doc_id) = self
                            .resolve_doc_ids(txn, &doc_composite_cid, &doc_block)
                            .await?
                            .and_then(|owners| owners.into_iter().next())
                        {
                            // Membership and docID gates; a mismatch is a skip.
                            if !self.is_member(txn, collection_short_id, &doc_id).await?
                                || expected_doc_id
                                    .as_deref()
                                    .is_some_and(|expected| expected != doc_id)
                            {
                                continue;
                            }
                            let priority = doc_block.delta.priority();
                            match doc_composites.get(&doc_id) {
                                None => {
                                    doc_composites.insert(doc_id, (priority, doc_composite_cid));
                                }
                                Some((existing_priority, _)) => {
                                    if priority > *existing_priority {
                                        doc_composites
                                            .insert(doc_id, (priority, doc_composite_cid));
                                    }
                                }
                            }
                        }
                    } else if let Some((doc, checkpoint)) =
                        crate::block::compaction::compacted_document_block(
                            &system,
                            &doc_composite_cid,
                        )
                        .await?
                    {
                        if doc.collection_short_id
                            == collection_short_id.unwrap_or(collection.root_id)
                        {
                            if let Some(doc_id) =
                                crate::docid::map::get_doc_id(&system, doc.doc_short_id).await?
                            {
                                if expected_doc_id.as_deref().is_none_or(|id| id == doc_id) {
                                    compacted.entry(doc_id).or_insert(checkpoint);
                                }
                            }
                        }
                    }
                }
            }

            // Traverse collection heads (previous collection blocks)
            if let Some(ref heads) = col_block.heads {
                for head_cid in heads {
                    if !visited.contains(head_cid) {
                        visited.insert(*head_cid);
                        if let Ok(head_block) = self.load_block(txn, head_cid).await {
                            queue.push_back((*head_cid, head_block));
                        }
                    }
                }
            }
        }

        // Reconstruct each document at its specific composite CID
        let mut documents = Vec::new();
        for (_priority, composite_cid) in doc_composites.values() {
            let composite_block = match self.load_block(txn, composite_cid).await {
                Ok(b) => b,
                Err(_) => continue,
            };
            let doc_id = match self
                .resolve_doc_ids(txn, composite_cid, &composite_block)
                .await?
                .and_then(|owners| owners.into_iter().next())
            {
                Some(id) => id,
                None => continue,
            };

            let snapshot = active_lww_snapshot(txn, &doc_id, &collection).await?;
            let cut = snapshot.as_ref().map(|snapshot| &snapshot.cut);
            let blocks = self
                .collect_blocks_to_genesis(
                    txn,
                    composite_cid,
                    &composite_block,
                    std::slice::from_ref(&doc_id),
                    cut,
                )
                .await?;
            let seed = snapshot
                .as_ref()
                .filter(|snapshot| blocks.contains_key(&snapshot.cut));
            if let Some(checkpoint) = compacted.remove(&doc_id) {
                if seed.is_none() {
                    return Err(Error::HistoryCompacted {
                        doc_id,
                        checkpoint: checkpoint.to_string(),
                    });
                }
            }
            let mut sorted_blocks: Vec<(Cid, Block)> = blocks.into_iter().collect();
            sorted_blocks.sort_by_key(|(_, block)| block.delta.priority());

            let document = replay_document(txn, &collection, &sorted_blocks, &doc_id, seed).await?;
            documents.push(document);
        }

        if let Some((doc_id, checkpoint)) = compacted.into_iter().next() {
            return Err(Error::HistoryCompacted {
                doc_id,
                checkpoint: checkpoint.to_string(),
            });
        }
        Ok(documents)
    }

    /// Parse a CID string, returning appropriate errors for invalid/unknown CIDs.
    fn parse_cid(cid_str: &str) -> Result<Cid> {
        Cid::from_str(cid_str).map_err(|_e| {
            // Go's CID library is more lenient: a CIDv1-shaped string decodes
            // and then misses in the blockstore, so surface the blockstore
            // miss (an error the runner propagates) rather than the
            // does-not-exist string it swallows as an empty result.
            if Self::looks_like_cidv1(cid_str) {
                Error::Serialization(BLOCK_NOT_FOUND.to_string())
            } else {
                Error::Serialization("invalid cid: selected encoding not supported".to_string())
            }
        })
    }

    /// Check if a string looks like a CIDv1.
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

    /// Resolve the DocID owning a block via the systemstore block-ownership
    /// index (`/d/b`). Deltas no longer carry docIDs (Go #4838).
    async fn resolve_doc_ids(
        &self,
        txn: &DbTxn,
        cid: &Cid,
        block: &Block,
    ) -> Result<Option<Vec<String>>> {
        let systemstore = txn.systemstore()?;
        crate::docid::map::resolve_block_doc_ids(&systemstore, cid, block).await
    }

    async fn canonical_doc_id(&self, txn: &DbTxn, doc_id: &str) -> Result<String> {
        let systemstore = txn.systemstore()?;
        let Some(doc_ref) = crate::docid::map::get_doc_ref(&systemstore, doc_id).await? else {
            return Ok(doc_id.to_string());
        };
        crate::docid::map::get_doc_id(&systemstore, doc_ref.doc_short_id)
            .await?
            .ok_or_else(|| {
                Error::InvalidDocument(format!(
                    "document short ID {} has no canonical DocID",
                    doc_ref.doc_short_id
                ))
            })
    }

    pub(crate) async fn get_document_at_anchor(
        &self,
        collection: &Arc<CollectionVersion>,
        doc_id: &str,
        anchor: query::fetcher::HistoricalAnchor<'_>,
    ) -> Result<AnchoredDocument> {
        use super::related_history::{cutoff, pending_versions, versions_through, Cutoff};
        use crate::docid::map::{get_doc_id, peek_doc_ref, peek_doc_short_id};

        let txn = self.txn.as_deref().ok_or(Error::TxnNotActive)?;
        let store = txn.systemstore()?;
        let Some(parent) = peek_doc_ref(&store, anchor.doc_id).await? else {
            return Ok(AnchoredDocument::Unrecorded);
        };
        let cid = Self::parse_cid(anchor.cid)?;
        // A parent version with no recorded position (one written before
        // positions were recorded) takes the current related document.
        let Some(cutoff) = cutoff(&store, parent.doc_short_id, &cid).await? else {
            return Ok(AnchoredDocument::Unrecorded);
        };
        let Some(short_id) =
            peek_doc_short_id(&store, collection.resolved_root_id(), doc_id).await?
        else {
            return Ok(AnchoredDocument::Absent);
        };
        // A cutoff the transaction itself wrote also sees the related
        // document's versions the transaction wrote.
        let pending = match cutoff {
            Cutoff::Pending => pending_versions(&store, short_id).await?,
            Cutoff::At(_) => Vec::new(),
        };
        let mut scan = versions_through(&store, short_id, &cutoff).await?;
        let mut missing = RapidHashSet::new();
        let blocks = async {
            let mut blocks = RapidHashMap::new();
            let mut budget = workers::Budget::new(128);
            let mut pending = pending.into_iter();
            loop {
                let entry = match pending.next() {
                    Some(entry) => entry,
                    None => match scan.next().await? {
                        Some(row) => row.value.to_vec(),
                        None => break,
                    },
                };
                budget.spend(1).await;
                let root = Cid::try_from(entry.as_slice()).map_err(|error| {
                    Error::Serialization(format!("invalid history CID: {error}"))
                })?;
                if !blocks.contains_key(&root) {
                    // A recorded version whose block is gone was pruned by
                    // retention: the related document cannot be read there.
                    let Some(block) = self.find_block(txn, &root).await? else {
                        let doc_id = get_doc_id(&store, short_id)
                            .await?
                            .unwrap_or_else(|| doc_id.to_string());
                        return Err(Self::missing_history(txn, &doc_id, &root).await?);
                    };
                    self.collect_history(txn, root, block, &mut blocks, &mut missing)
                        .await;
                }
            }
            Ok::<_, Error>(blocks)
        }
        .await;
        let closed = scan.close().await;
        let mut blocks = blocks?;
        closed?;
        // A tombstone ends this short ID's lifetime, including on a concurrent branch.
        if blocks.is_empty()
            || blocks.values().any(|block| {
                matches!(&block.delta, CrdtDelta::Composite(payload) if payload.status == 2)
            })
        {
            return Ok(AnchoredDocument::Absent);
        }
        let doc_id = get_doc_id(&store, short_id)
            .await?
            .ok_or_else(|| Error::InvalidDocument(format!("no DocID for document {short_id}")))?;
        let missing: Vec<Cid> = missing.into_iter().collect();
        self.refuse_pruned(txn, std::slice::from_ref(&doc_id), &missing)
            .await?;
        self.decrypt_blocks(txn, &cid, &mut blocks).await?;
        let mut blocks: Vec<_> = blocks.into_iter().collect();
        blocks.sort_unstable_by_key(|(cid, block)| (block.delta.priority(), *cid));
        replay_document(txn, collection, &blocks, &doc_id, None)
            .await
            .map(|document| AnchoredDocument::At(Box::new(document)))
    }

    /// The document whose retained history metadata names a pruned commit.
    async fn pruned_target(
        &self,
        txn: &DbTxn,
        cid: &Cid,
        expected_doc_id: Option<&str>,
        collection_short_id: Option<u32>,
        collection: &CollectionVersion,
    ) -> Result<Option<String>> {
        let systemstore = txn.systemstore()?;
        let mut short_ids = Vec::new();
        if let Some(expected) = expected_doc_id {
            let canonical = self.canonical_doc_id(txn, expected).await?;
            if let Some(doc_ref) = crate::docid::map::get_doc_ref(&systemstore, &canonical).await? {
                if collection_short_id.is_none_or(|id| id == doc_ref.collection_short_id) {
                    short_ids.push(doc_ref.doc_short_id);
                }
            }
        } else {
            for owner in
                crate::docid::map::get_doc_ids_for_block(&systemstore, &cid.to_string()).await?
            {
                let Some(doc_ref) = crate::docid::map::get_doc_ref(&systemstore, &owner).await?
                else {
                    continue;
                };
                if collection_short_id.is_none_or(|id| id == doc_ref.collection_short_id)
                    && crate::block::compaction::compacted_at(
                        &systemstore,
                        doc_ref.doc_short_id,
                        cid,
                    )
                    .await?
                    .is_some()
                {
                    return Ok(Some(owner));
                }
            }
        }

        if expected_doc_id.is_none()
            && collection_short_id.is_some()
            && collection.retention_max_depth.is_some()
        {
            let datastore = txn.datastore()?;
            for prefix in [DOC_KEY_PREFIX, DELETED_KEY_PREFIX] {
                let mut prefix = prefix.to_vec();
                prefix.extend_from_slice(collection.collection_id.as_bytes());
                prefix.push(b'/');
                let prefix_len = prefix.len();
                let mut iter = datastore
                    .iterator(IterOptions::new().with_prefix(prefix))
                    .await?;
                while let Some(pair) = iter.next().await.map_err(Error::Storage)? {
                    if let Ok(doc_short_id) = decode_doc_short_id(&pair.key[prefix_len..]) {
                        short_ids.push(doc_short_id);
                    }
                }
                iter.close().await.map_err(Error::Storage)?;
            }
        }
        short_ids.sort_unstable();
        short_ids.dedup();

        let headstore = txn.headstore()?;
        for doc_short_id in short_ids {
            if crate::block::compaction::compacted_at(&systemstore, doc_short_id, cid)
                .await?
                .is_some()
            {
                return crate::docid::map::get_doc_id(&systemstore, doc_short_id).await;
            }
            let entries =
                crate::block::priority::document_entries(&headstore, doc_short_id).await?;
            if entries.iter().any(|(_, entry)| entry == cid) {
                return crate::docid::map::get_doc_id(&systemstore, doc_short_id).await;
            }
        }
        Ok(None)
    }

    /// Collect all blocks from target CID back to genesis using BFS.
    ///
    /// Returns a map of CID -> Block for all blocks in the history. A block
    /// a history prune of `doc_ids` deleted fails the walk: the version
    /// cannot be rebuilt without it.
    async fn collect_blocks_to_genesis(
        &self,
        txn: &DbTxn,
        start_cid: &Cid,
        start_block: &Block,
        doc_ids: &[String],
        cut: Option<&Cid>,
    ) -> Result<RapidHashMap<Cid, Block>> {
        let mut missing = Vec::new();
        let mut blocks = RapidHashMap::new();
        let mut visited: RapidHashSet<Cid> = RapidHashSet::new();
        let mut queue: VecDeque<Cid> = VecDeque::new();

        // Start with the target block
        blocks.insert(*start_cid, start_block.clone());
        visited.insert(*start_cid);

        if cut == Some(start_cid) {
            return Ok(blocks);
        }

        // LWW field blocks carry their value; their predecessor chain is not
        // part of replay and may have been compacted away.
        if !matches!(&start_block.delta, CrdtDelta::Lww(_)) {
            if let Some(ref heads) = start_block.heads {
                for head_cid in heads {
                    queue.push_back(*head_cid);
                }
            }
        }

        // Also traverse links (for composite blocks that link to field blocks)
        if let Some(ref links) = start_block.links {
            for link in links {
                if !visited.contains(&link.link) {
                    queue.push_back(link.link);
                }
            }
        }

        // BFS traversal
        while let Some(cid) = queue.pop_front() {
            if visited.contains(&cid) {
                continue;
            }
            visited.insert(cid);

            let block = match self.find_block(txn, &cid).await {
                Ok(Some(block)) => block,
                Ok(None) => {
                    missing.push(cid);
                    continue;
                }
                Err(_) => continue,
            };

            if cut == Some(&cid) {
                blocks.insert(cid, block);
                continue;
            }

            // Queue heads for further traversal, except an LWW field block's
            // superseded history which the certified snapshot replaces.
            if !matches!(&block.delta, CrdtDelta::Lww(_)) {
                if let Some(ref heads) = block.heads {
                    for head_cid in heads {
                        if !visited.contains(head_cid) {
                            queue.push_back(*head_cid);
                        }
                    }
                }
            }

            // Queue links for composite blocks
            if let Some(ref links) = block.links {
                for link in links {
                    if !visited.contains(&link.link) {
                        queue.push_back(link.link);
                    }
                }
            }

            blocks.insert(cid, block);
        }

        self.refuse_pruned(txn, doc_ids, &missing).await?;
        self.decrypt_blocks(txn, start_cid, &mut blocks).await?;
        Ok(blocks)
    }

    /// Every block reachable from `start`, into `blocks`; the CIDs the
    /// blockstore does not hold go into `missing`.
    async fn collect_history(
        &self,
        txn: &DbTxn,
        start: Cid,
        block: Block,
        blocks: &mut RapidHashMap<Cid, Block>,
        missing: &mut RapidHashSet<Cid>,
    ) {
        let mut queue = VecDeque::new();
        let mut budget = workers::Budget::new(128);
        Self::enqueue_ancestors(&block, &mut queue);
        blocks.insert(start, block);
        while let Some(cid) = queue.pop_front() {
            budget.spend(1).await;
            if blocks.contains_key(&cid) || missing.contains(&cid) {
                continue;
            }
            if let Ok(block) = self.load_block(txn, &cid).await {
                Self::enqueue_ancestors(&block, &mut queue);
                blocks.insert(cid, block);
            } else {
                missing.insert(cid);
            }
        }
    }

    fn enqueue_ancestors(block: &Block, queue: &mut VecDeque<Cid>) {
        if !matches!(&block.delta, CrdtDelta::Lww(_)) {
            queue.extend(block.heads.iter().flatten().copied());
        }
        queue.extend(block.links.iter().flatten().map(|link| link.link));
    }

    /// Fail when a block the walk did not find is one of `doc_ids`' commits:
    /// its priority index entry outlives the block only when a history prune
    /// deleted it.
    async fn refuse_pruned(&self, txn: &DbTxn, doc_ids: &[String], missing: &[Cid]) -> Result<()> {
        if missing.is_empty() {
            return Ok(());
        }
        let systemstore = txn.systemstore()?;
        let headstore = txn.headstore()?;
        for doc_id in doc_ids {
            let Some(doc_ref) = crate::docid::map::get_doc_ref(&systemstore, doc_id).await? else {
                continue;
            };
            let entries =
                crate::block::priority::document_entries(&headstore, doc_ref.doc_short_id).await?;
            if let Some((_, cid)) = entries.iter().find(|(_, cid)| missing.contains(cid)) {
                return Err(Self::missing_history(txn, doc_id, cid).await?);
            }
        }
        Ok(())
    }

    async fn missing_history(txn: &DbTxn, doc_id: &str, cid: &Cid) -> Result<Error> {
        let system = txn.systemstore()?;
        if let Some(doc_ref) = crate::docid::map::get_doc_ref(&system, doc_id).await? {
            if let Some(cut) =
                crate::block::compaction::compacted_at(&system, doc_ref.doc_short_id, cid).await?
            {
                return Ok(Error::HistoryCompacted {
                    doc_id: doc_id.to_owned(),
                    checkpoint: cut.to_string(),
                });
            }
        }
        Ok(Error::HistoryPruned {
            doc_id: doc_id.to_owned(),
            cid: cid.to_string(),
        })
    }

    /// A block from the blockstore by CID, its payload as stored, or `None`
    /// when the blockstore has none.
    async fn find_block(&self, txn: &DbTxn, cid: &Cid) -> Result<Option<Block>> {
        let blockstore = txn.blockstore()?;
        let Some(data) = blockstore.get(&cid.to_bytes()).await? else {
            return Ok(None);
        };
        Block::from_dag_cbor(&data)
            .map(Some)
            .map_err(|e| Error::Serialization(format!("Failed to decode block: {}", e)))
    }

    /// Load a block from blockstore by CID, its payload as stored.
    async fn load_block(&self, txn: &DbTxn, cid: &Cid) -> Result<Block> {
        let blockstore = txn.blockstore()?;

        let key = cid.to_bytes();
        let data = blockstore
            .get(&key)
            .await
            .map_err(Error::from)?
            .ok_or_else(|| Error::Serialization(BLOCK_NOT_FOUND.to_string()))?;

        Block::from_dag_cbor(&data)
            .map_err(|e| Error::Serialization(format!("Failed to decode block: {}", e)))
    }

    /// Decrypts the encrypted field deltas of a walk, with every distinct
    /// key it needs asked for in one request. A block whose key is not
    /// released is left out of the history, as a block that cannot be read
    /// is; the walk's own `start` block fails the read instead.
    async fn decrypt_blocks(
        &self,
        txn: &DbTxn,
        start: &Cid,
        blocks: &mut RapidHashMap<Cid, Block>,
    ) -> Result<()> {
        let mut cids: Vec<Cid> = blocks
            .values()
            .filter(|block| block.delta.field().is_some())
            .filter_map(|block| block.encryption)
            .collect();
        if cids.is_empty() {
            return Ok(());
        }
        cids.sort_unstable();
        cids.dedup();
        let keys = self.read_keys(txn, &cids).await?;
        let mut unreadable = Vec::new();
        for (cid, block) in blocks.iter_mut() {
            let Some(encryption_cid) = block.encryption else {
                continue;
            };
            let Some(payload) = block.delta.field_data_mut() else {
                continue;
            };
            let plaintext = keys
                .get(&encryption_cid)
                .ok_or_else(|| format!("encryption key {encryption_cid} is unavailable"))
                .and_then(|key| key.clone())
                .and_then(|key| decrypt_with_key(payload, &key));
            match plaintext {
                Ok(plaintext) => *payload = plaintext,
                Err(error) if cid == start => return Err(Error::Serialization(error)),
                Err(error) => {
                    tracing::debug!(
                        block = %cid,
                        %encryption_cid,
                        %error,
                        "historical block left out: its key is not released"
                    );
                    unreadable.push(*cid);
                }
            }
        }
        for cid in unreadable {
            blocks.remove(&cid);
        }
        Ok(())
    }

    /// One delta's decryption through the same key path as a walk's.
    #[cfg(test)]
    async fn decrypt_block_data(
        &self,
        txn: &DbTxn,
        data: &[u8],
        encryption_cid: &Cid,
    ) -> Result<Vec<u8>> {
        let key = self
            .read_keys(txn, std::slice::from_ref(encryption_cid))
            .await?
            .remove(encryption_cid)
            .unwrap_or_else(|| Err(format!("encryption key {encryption_cid} is unavailable")))
            .map_err(Error::Serialization)?;
        decrypt_with_key(data, &key).map_err(Error::Serialization)
    }

    /// The keys `cids` names, each with the reason it has none: through the
    /// KMS in one request (an attempt with a prepared-input memo reads the
    /// answer from it, or ends asking for it), or, without a KMS, from the
    /// encryption blocks this node stores.
    async fn read_keys(
        &self,
        txn: &DbTxn,
        cids: &[Cid],
    ) -> Result<RapidHashMap<Cid, std::result::Result<[u8; 32], String>>> {
        let Some(kms) = &self.kms else {
            let mut keys = RapidHashMap::with_capacity(cids.len());
            for cid in cids {
                keys.insert(*cid, self.stored_key(txn, cid).await?);
            }
            return Ok(keys);
        };
        let request_context = self.kms_request_context();
        let Some(inputs) = &self.prepared_inputs else {
            let answers = kms
                .get_keys_each(&request_context, cids)
                .await
                .map_err(|e| {
                    Error::Serialization(format!("failed to fetch encryption key: {e}"))
                })?;
            return Ok(cids
                .iter()
                .copied()
                .zip(answers.into_iter().map(|answer| {
                    answer.map_err(|e| format!("failed to fetch encryption key: {e}"))
                }))
                .collect());
        };
        let request = crate::write::prepare::kms_input_request(
            crate::write::prepare::PreparedKmsOperation::ReadKeys {
                cids: cids.iter().map(ToString::to_string).collect(),
                caller_identity: request_context.user_identity().map(ToString::to_string),
            },
        );
        let response = inputs
            .get(&request)
            .ok_or(Error::Query(query::error::QueryError::NeedsInput(request)))?;
        let answers: Vec<crate::write::prepare::PreparedReadKey> =
            serde_json::from_slice(&response).map_err(|error| {
                Error::Serialization(format!("invalid prepared read keys: {error}"))
            })?;
        if answers.len() != cids.len()
            || answers
                .iter()
                .zip(cids)
                .any(|(answer, cid)| answer.cid != cid.to_string())
        {
            return Err(Error::Serialization(
                "prepared read keys do not match the encryption blocks".into(),
            ));
        }
        Ok(cids
            .iter()
            .copied()
            .zip(answers.into_iter().map(|answer| {
                answer.key.and_then(|key| {
                    key.try_into()
                        .map_err(|_| "prepared read key is not 32 bytes".to_string())
                })
            }))
            .collect())
    }

    /// The key an `Encryption` block this node stores carries: the encstore
    /// first, then the blockstore.
    async fn stored_key(
        &self,
        txn: &DbTxn,
        encryption_cid: &Cid,
    ) -> Result<std::result::Result<[u8; 32], String>> {
        let encryption_key = encryption_cid.to_bytes();
        let encstore = txn.encstore()?;
        let blockstore = txn.blockstore()?;
        let encryption_data =
            if let Some(data) = encstore.get(&encryption_key).await.map_err(Error::from)? {
                data
            } else {
                match blockstore.get(&encryption_key).await.map_err(Error::from)? {
                    Some(data) => data,
                    None => {
                        return Ok(Err(format!(
                            "encryption block {} is unavailable",
                            encryption_cid
                        )))
                    }
                }
            };
        let encryption = Encryption::from_dag_cbor(&encryption_data)
            .map_err(|e| Error::Serialization(format!("failed to decode encryption block: {e}")))?;
        Ok(encryption
            .key
            .try_into()
            .map_err(|_| "invalid AES-256 encryption key".to_string()))
    }

    /// The KMS request a read key is fetched under: the identity reading, or
    /// the one acting in [`defra_core::RequestContext::ambient`] when the
    /// fetcher names none.
    pub fn kms_request_context(&self) -> kms::RequestContext {
        self.caller_identity
            .clone()
            .or_else(|| {
                defra_core::RequestContext::ambient()
                    .identity()
                    .and_then(|did| identity::Did::new(did).ok())
            })
            .map(kms::RequestContext::with_user)
            .unwrap_or_else(kms::RequestContext::anonymous)
    }
}

async fn replay_document(
    txn: &DbTxn,
    collection: &Arc<CollectionVersion>,
    blocks: &[(Cid, Block)],
    doc_id: &str,
    seed: Option<&LwwCheckpointSnapshot>,
) -> Result<Document> {
    let replay = |recorded: &defra_core::json_crdt::RecordedBlock<'_>| {
        replay_deltas(txn.crdts(), collection, blocks, doc_id, seed, recorded)
    };
    let error = match replay(&|_: &[u8]| false) {
        Err(
            error @ Error::Crdt(FieldCrdtError::Core(defra_core::Error::JsonPathTooDeep { .. })),
        ) => error,
        result => return result,
    };
    let systemstore = txn.systemstore()?;
    let Some(doc) = crate::docid::map::get_doc_ref(&systemstore, doc_id).await? else {
        return Err(error);
    };
    // The priority index can be backfilled from ancestors in the cache.
    // Require an ownership edge as well as publication for this document.
    // The normal replay path needs neither lookup.
    let headstore = txn.headstore()?;
    let mut recorded = RapidHashSet::new();
    for (cid, block) in blocks {
        if matches!(&block.delta, CrdtDelta::Json(_))
            && crate::block::heads::document::is_published(
                &headstore,
                doc.doc_short_id,
                block.delta.priority(),
                cid,
            )
            .await?
            && crate::docid::map::owns_block(&systemstore, &cid.to_string(), doc_id).await?
        {
            recorded.insert(cid.to_bytes());
        }
    }
    replay(&|cid: &[u8]| recorded.contains(cid))
}

/// Replay CRDT deltas to reconstruct document state.
///
/// Blocks should be sorted by priority (ascending) before calling this method.
fn replay_deltas(
    crdts: &crdt::Crdts,
    collection: &Arc<CollectionVersion>,
    blocks: &[(Cid, Block)],
    doc_id: &str,
    seed: Option<&LwwCheckpointSnapshot>,
    recorded: &defra_core::json_crdt::RecordedBlock<'_>,
) -> Result<Document> {
    let mut fields: RapidHashMap<String, StoredField> = RapidHashMap::new();
    let mut histories: RapidHashMap<String, Vec<CausalBlock>> = RapidHashMap::new();
    let mut tagged: RapidHashMap<String, Vec<TaggedBlock>> = RapidHashMap::new();
    let mut is_deleted = false;
    let mut max_composite_priority: u64 = 0;

    if let Some(seed) = seed {
        let profile = if collection.proof_history {
            defra_core::BlockCidProfile::Blake2s256
        } else {
            defra_core::BlockCidProfile::Sha2_256
        };
        for (name, field) in &seed.fields {
            let state = match profile {
                defra_core::BlockCidProfile::Blake2s256 => {
                    let definition = collection.field_by_name(name).ok_or_else(|| {
                        Error::Serialization("checkpoint field is absent from its schema".into())
                    })?;
                    field.to_stored_state(definition, profile)?
                }
                defra_core::BlockCidProfile::Sha2_256 => StoredField {
                    name: name.clone(),
                    kind: crdt::stored::ValueKind::Lww,
                    priority: field.priority,
                    value: field.value.clone(),
                },
            };
            fields.insert(name.clone(), state);
        }
        is_deleted = seed.deleted;
        max_composite_priority = seed
            .heads
            .iter()
            .find(|head| head.field == "C" && head.cid == seed.cut)
            .ok_or_else(|| Error::Serialization("checkpoint is missing its composite head".into()))?
            .priority;
    }

    // An Immutable block replays as the LWW field deltas it replaces.
    let deltas = blocks.iter().flat_map(|(cid, block)| {
        let deltas = match &block.delta {
            CrdtDelta::Immutable(payload) if !collection.proof_history => payload
                .lww_deltas()
                .map(|delta| std::borrow::Cow::Owned(CrdtDelta::Lww(delta)))
                .collect(),
            other => vec![std::borrow::Cow::Borrowed(other)],
        };
        deltas.into_iter().map(move |delta| (cid, block, delta))
    });
    for (cid, block, delta) in deltas {
        if seed.is_some_and(|seed| seed.cut == *cid) {
            continue;
        }
        if collection.proof_history {
            let profile = defra_core::BlockCidProfile::Blake2s256;
            let canonical = block
                .to_dag_cbor()
                .map_err(|error| Error::Serialization(error.to_string()))?;
            blockstore::verify_dag_block_cid(cid, &canonical, profile)
                .map_err(|error| Error::Serialization(error.to_string()))?;
            if block.signature.is_some() || block.encryption.is_some() || block.no_owner {
                return Err(Error::Serialization(
                    "unsupported proof-profile history block".into(),
                ));
            }
            match &block.delta {
                CrdtDelta::Lww(delta) => {
                    replay_proof_field(collection, &mut fields, cid, delta)?;
                    continue;
                }
                CrdtDelta::Composite(delta)
                    if delta.collection_version_id == collection.version_id => {}
                _ => {
                    return Err(Error::Serialization(
                        "unsupported proof-profile history delta".into(),
                    ))
                }
            }
        }
        if let Some(field_delta) = delta.field() {
            if !causal_history(
                crdts,
                collection,
                &mut histories,
                cid,
                block,
                &delta,
                &field_delta,
            )? && !tagged_history(
                crdts,
                collection,
                &mut tagged,
                cid,
                block,
                &delta,
                &field_delta,
            ) {
                replay_field(crdts, collection, &mut fields, &delta, &field_delta);
            }
            continue;
        }
        match delta.as_ref() {
            CrdtDelta::Composite(payload) if payload.priority >= max_composite_priority => {
                // Track document status from composite blocks.
                // The highest-priority composite determines the final status.
                max_composite_priority = payload.priority;
                is_deleted = payload.status == 2;
            }
            _ => {
                // Collection and schema definition deltas are not relevant for document reconstruction
            }
        }
    }

    // A causal field is the replay of its whole history.
    for (name, history) in histories {
        let Some(field) = collection.field_by_name(&name) else {
            continue;
        };
        let Some(crdt) = crdts.field(field.crdt_type) else {
            continue;
        };
        let Some(causal) = crdt.causal() else {
            continue;
        };
        let state = causal
            .replay(field, &history)
            .and_then(|value| crdt.state(field, 0, &value))
            .map_err(|e| Error::Serialization(e.to_string()))?;
        fields.insert(name, state);
    }

    // A tagged field is the replay of its whole history.
    for (name, history) in tagged {
        let Some((field, tagged)) = collection
            .field_by_name(&name)
            .and_then(|field| Some((field, crdts.field(field.crdt_type)?.tagged()?)))
        else {
            continue;
        };
        let state = if field.crdt_type == CType::Json {
            JsonField::replay_recorded(field, &history, recorded).map_err(Error::from)?
        } else {
            tagged
                .replay(field, &history)
                .map_err(|e| Error::Serialization(e.to_string()))?
        };
        if let Some(state) = state {
            fields.insert(name, state);
        }
    }

    // Build document from collected field values
    let mut document = Document::new(collection.clone());
    for (field_name, state) in fields {
        // A deleted value (a tombstone) leaves the field unset.
        if state.value.is_empty() {
            continue;
        }
        match state.materialize(crdts) {
            Some(value) if collection.proof_history && value.is_nil() => {}
            Some(value) => document.set_unchecked(field_name, value),
            None if state.kind == ValueKind::Json => {
                return Err(Error::Serialization(format!(
                    "invalid local JSON CRDT value for field '{field_name}'"
                )));
            }
            None => tracing::warn!(
                field_name = %field_name,
                "Undecodable field state during replay"
            ),
        }
    }

    // Set document ID
    if let Ok(doc_id_obj) = document::DocID::from_string(doc_id) {
        document.set_id(doc_id_obj);
    }

    // Set deleted status from composite block
    if is_deleted {
        document.set_deleted(true);
    }

    Ok(document)
}

/// Add a field block to its field's history when the field is causal, and
/// report whether it was. A block the field's type cannot read fails the
/// read: every later block counts in its version, so the history cannot
/// replay without it.
fn causal_history(
    crdts: &crdt::Crdts,
    collection: &CollectionVersion,
    histories: &mut RapidHashMap<String, Vec<CausalBlock>>,
    cid: &Cid,
    block: &Block,
    delta: &CrdtDelta,
    field_delta: &FieldDelta<'_>,
) -> Result<bool> {
    let name = field_delta.field_name;
    let Some(field) = collection.field_by_name(name).filter(|field| {
        crdts
            .field(field.crdt_type)
            .is_some_and(|crdt| crdt.causal().is_some())
    }) else {
        return Ok(false);
    };
    let op = crdts
        .delta(delta, field.crdt_type)
        .map_err(|error| error.to_string())
        .and_then(|writer| {
            crdt::history_op(writer, field, field_delta.data).map_err(|error| error.to_string())
        })
        .map_err(|error| {
            Error::Serialization(format!(
                "field '{name}' block {cid} cannot be read: {error}"
            ))
        })?;
    histories
        .entry(name.to_owned())
        .or_default()
        .push(CausalBlock {
            id: cid.to_bytes(),
            parents: block.heads.iter().flatten().map(Cid::to_bytes).collect(),
            op,
        });
    Ok(true)
}

/// Add a field block to its field's history when the field is tagged, and
/// report whether it was.
fn tagged_history(
    crdts: &crdt::Crdts,
    collection: &CollectionVersion,
    histories: &mut RapidHashMap<String, Vec<TaggedBlock>>,
    cid: &Cid,
    block: &Block,
    delta: &CrdtDelta,
    field_delta: &FieldDelta<'_>,
) -> bool {
    let name = field_delta.field_name;
    let Some(field) = collection.field_by_name(name).filter(|field| {
        crdts
            .field(field.crdt_type)
            .is_some_and(|crdt| crdt.tagged().is_some())
    }) else {
        return false;
    };
    match crdts.delta(delta, field.crdt_type) {
        Ok(_) => histories
            .entry(name.to_owned())
            .or_default()
            .push(TaggedBlock {
                cid: cid.to_bytes(),
                parents: block.heads.iter().flatten().map(Cid::to_bytes).collect(),
                priority: field_delta.priority,
                data: field_delta.data.to_vec(),
            }),
        Err(error) => {
            tracing::warn!(field_name = %name, %error, "Refused field block during replay")
        }
    }
    true
}

fn replay_proof_field(
    collection: &CollectionVersion,
    fields: &mut RapidHashMap<String, StoredField>,
    cid: &Cid,
    delta: &defra_core::LwwDeltaPayload,
) -> Result<()> {
    use crdt::{field::LwwField, FieldCrdt};

    let field = collection
        .field_by_name(&delta.field_name)
        .filter(|field| {
            field.crdt_type == CType::LwwRegister
                && delta.collection_version_id == collection.version_id
        })
        .ok_or_else(|| {
            Error::Serialization("proof-profile field is absent from its schema".into())
        })?;
    let digest = cid
        .hash()
        .digest()
        .try_into()
        .map_err(|_| Error::Serialization("invalid proof-profile winner digest".into()))?;
    let incoming = LwwField
        .block_state_with_digest(field, delta.priority, digest, &delta.data)
        .map_err(|error| Error::Serialization(error.to_string()))?;
    match fields.get_mut(&delta.field_name) {
        Some(state) => {
            LwwField.merge(state, incoming).ok_or_else(|| {
                Error::Serialization("invalid proof-profile register state".into())
            })?;
        }
        None => {
            fields.insert(delta.field_name.clone(), incoming);
        }
    }
    Ok(())
}

/// Merge one field block into the replayed states, through the CRDT that
/// wrote it, exactly as a live merge does.
fn replay_field(
    crdts: &crdt::Crdts,
    collection: &CollectionVersion,
    fields: &mut RapidHashMap<String, StoredField>,
    delta: &CrdtDelta,
    field_delta: &FieldDelta<'_>,
) {
    let name = field_delta.field_name;
    let declared = collection.field_by_name(name);
    let crdt = match crdts.delta(delta, declared.map_or(CType::None, |field| field.crdt_type)) {
        Ok(crdt) => crdt,
        Err(error) => {
            tracing::warn!(field_name = %name, %error, "Refused field block during replay");
            return;
        }
    };
    let undeclared;
    let field = match declared {
        Some(field) => field,
        None => {
            undeclared =
                FieldDescription::new("", name, FieldKind::Scalar(ScalarKind::None), crdt.ctype());
            &undeclared
        }
    };
    let incoming = match crate::collection::value::replay_block_state(crdt, field, field_delta) {
        Ok(incoming) => incoming,
        Err(error) => {
            tracing::warn!(field_name = %name, %error, "Undecodable field block during replay");
            return;
        }
    };
    match fields.get_mut(name) {
        Some(state) => {
            if crdt.merge(state, incoming).is_none() {
                tracing::warn!(field_name = %name, "Unmergeable field block during replay");
            }
        }
        None => {
            fields.insert(name.to_owned(), incoming);
        }
    }
}

#[cfg(test)]
#[path = "versioned_retry_tests.rs"]
mod retry_tests;

#[cfg(test)]
#[path = "versioned_replay_tests.rs"]
mod replay_tests;

/// AES-GCM decryption of a historical field delta.
fn decrypt_with_key(data: &[u8], key: &[u8; 32]) -> std::result::Result<Vec<u8>, String> {
    crypto::encryption::aes::decrypt_aes(None, data, key, &[])
        .map_err(|e| format!("failed to decrypt versioned block: {e}"))
}
