//! Database merge handler for processing incoming P2P blocks.
//!
//! This module implements the `MergeHandler` trait from the P2P layer,
//! bridging incoming blocks to the CRDT system for document merging.

mod authorization;
mod batch;

/// The skip of a field block merged on its own whose owning document it
/// cannot tell: the block is applied when its composite merges, which names
/// it. A restore merges that composite after it, in file order.
pub(crate) const FIELD_BLOCK_MERGED_VIA_COMPOSITE: &str =
    "field block has no unambiguous owner; merged via its composite";
mod blob_seal;
mod block_reads;
mod chunk_identity;
mod chunk_signer;
mod collection;
pub mod composite;
mod composite_fields;
mod composite_heads;
pub mod composite_persist;
mod create_gate;
mod definition;
mod definition_chunks;
mod definition_pieces;
mod dispatch;
mod doc_identity;
mod encryption;
pub(crate) mod error;
mod field;
mod field_causal;
mod field_ops;
mod field_state;
mod field_tagged;
mod frame_source;
pub mod genesis_access;
mod grant_input;
mod history;
pub mod hook;
mod merge_keys;
mod parked;
mod parked_acp;
mod policy_redrives;
mod protected_update;
mod recovery;
mod replica_plan;
mod replicator_grant;
#[cfg(test)]
#[path = "../../../tests/merge/retry_wakes.rs"]
mod retry_wakes;
pub mod se_merge;
mod signature;
mod stale_version;
pub(crate) use batch::{
    drain_post_commit_actions, OrderedBroadcast, PendingFieldBlockFinalization, PendingMergeEvent,
    PendingPostCommitAction,
};
pub(crate) use signature::verify_signature_data;

pub use error::{HistoryRejection, MergeError};
pub use field::FieldMergeResult;

use kovan_map::HopscotchMap;
use kovan_queue::seg_queue::SegQueue;
use rapidhash::fast::RandomState;
use rapidhash::{RapidHashMap, RapidHashSet};
use std::sync::atomic::AtomicBool;
use std::sync::Arc;

use blockstore::{Blockstore, DynBlockstore};
use cid::Cid;
use datastore::NamespaceView;
use defra_core::block::{
    Block, CollectionDefinitionDeltaPayload, CrdtDelta, FieldDefinitionDeltaPayload,
    IMMUTABLE_LINK_NAME,
};
use defra_core::merge::{BlockMetadata, MergeErrorDisposition, MergeOutcome};
use document::{DocID, Document, NormalValue};
use events::{MergeCompleteData, Message, Update};
use schema::{
    self, CType, CollectionSource, CollectionVersion, FieldDescription, FieldKind, QuerySource,
    ScalarKind,
};
use storage::corekv::{Key, Store};
use storage::keys::systemstore::{CollectionKey, CollectionVersionKey};
use zeroize::Zeroizing;

use crate::collection::Collection;
use crate::database::DB;
use crate::index::IndexManager;
use hook::CompositeMergeHook;

/// Default maximum parent-chain depth for merge operations.
///
/// Bounds the work and heap used while traversing a malicious or corrupt DAG,
/// while leaving room for long-lived documents with thousands of updates.
/// Valid depths are `0..DEFAULT_MAX_MERGE_DEPTH`.
pub const DEFAULT_MAX_MERGE_DEPTH: usize = 8192;

/// A lock-free set of block CIDs.
pub type CidSet = HopscotchMap<Cid, (), RandomState>;

/// CIDs already merged into a particular generation of the stored state. A
/// purge or truncate advances the generation, so an entry from before it no
/// longer counts as merged.
pub type MergedCids = HopscotchMap<Cid, u64, RandomState>;

/// Decryption keys fetched outside the engine-owned attempts of one merge,
/// shared by those attempts without a lock.
pub(crate) type RetryDecryptionKeys = Arc<HopscotchMap<Cid, Zeroizing<[u8; 32]>, RandomState>>;

/// An empty [`RetryDecryptionKeys`].
pub(crate) fn retry_decryption_keys() -> RetryDecryptionKeys {
    Arc::new(HopscotchMap::with_hasher(RandomState::default()))
}

/// The error for a merge attempt that asked again for a key it was given:
/// running it again would only ask again.
pub(crate) fn repeated_key_request(encryption_cid: &Cid) -> MergeError {
    MergeError::MergeFailed(format!(
        "merge requested decryption key {encryption_cid} again after it was provided"
    ))
}

/// An empty [`CidSet`].
pub fn cid_set() -> CidSet {
    CidSet::with_hasher(RandomState::default())
}

fn record_merged<I>(merged: &MergedCids, generation: u64, cids: I)
where
    I: IntoIterator<Item = Cid>,
{
    for cid in cids {
        // An older merge can finish its post-commit work after re-sync.
        merged.compute(cid, |cached| {
            Some(generation.max(cached.copied().unwrap_or_default()))
        });
    }
}

/// Database merge handler that processes incoming P2P blocks.
///
/// This handler decodes IPLD blocks, extracts CRDT deltas, and applies
/// them to the database using the appropriate CRDT type.
pub struct DbMergeHandler {
    /// Reference to the database for creating transactions.
    pub(crate) db: Arc<DB>,
    /// Reference to the blockstore for loading linked blocks.
    pub(crate) blockstore: Arc<DynBlockstore>,
    /// Shared parent-chain depth policy for identity and merge traversals.
    max_merge_depth: usize,
    history_mode: bool,
    single_history_turn: bool,
    /// Optional merge hook for policy-specific behavior around composite merges.
    composite_merge_hook: Arc<regolith::sync::OnceCell<Arc<dyn CompositeMergeHook>>>,
    /// Tracks composite CIDs that have already been merged at a document
    /// generation, preventing duplicate processing from concurrent
    /// dual-broadcast paths (doc topic + collection topic). Matches Go's
    /// `loadComposites` dedup guard while a purge or truncate can make the
    /// same CID mergeable again.
    pub(crate) merged_composites: Arc<MergedCids>,
    /// Tracks collection CIDs that have already been merged, preventing
    /// replayed collection blocks from re-adding obsolete collection heads.
    /// An unfiltered truncate deletes the history, so it advances the
    /// generation these entries record.
    pub(crate) merged_collections: Arc<MergedCids>,
    /// Optional SE encryption key for generating search artifacts on replicated documents.
    /// When set, the merge handler generates SE artifacts after merging documents
    /// that belong to collections with encrypted indexes.
    se_enc_key: Arc<regolith::sync::OnceCell<Zeroizing<Vec<u8>>>>,
    /// Optional repusher for fanning SE artifacts to this node's replicators
    /// after a merge commits. Mirrors Go, where a merging node re-enters
    /// `SendUpdate` and runs the SE push handler (`internal/db/p2p/p2p.go:709`).
    #[cfg(not(target_arch = "wasm32"))]
    se_repusher: Arc<regolith::sync::OnceCell<Arc<dyn crate::merge::SeArtifactRepusher>>>,
    /// Optional KMS service. When set, `decrypt_block_data` routes DEK
    /// retrieval through the KMS (NAC/DAC-gated, cross-peer fetch) instead
    /// of reading the raw key directly from the Encryption block.
    kms: Arc<regolith::sync::OnceCell<Arc<dyn kms::KmsService>>>,
    /// Request-scoped DEKs prepared outside an engine-owned merge attempt.
    /// `None` means this handler is on the legacy non-retry path.
    retry_decryption_keys: Option<RetryDecryptionKeys>,
    retry_prefetch_requested: Option<Arc<AtomicBool>>,
    /// Request-scoped prepared external inputs (e.g. replacement embeddings for
    /// late old-generation chunks), resolved outside regolith retry attempts.
    retry_inputs: Option<Arc<query::prepared::PreparedInputMemo>>,
    grant_inputs: Option<grant_input::GrantInputs>,
    /// Keys fetched before this merge's own transaction (see
    /// `merge_keys`): consulted before any request to the KMS.
    prepared_keys: Option<merge_keys::PreparedMergeKeys>,
    /// Decrypt with keys this node holds only: a key held elsewhere is
    /// unavailable, and no peer is asked.
    local_keys_only: bool,
    /// Encryption CIDs with a background DEK prefetch currently in flight, so
    /// repeated deliveries of the same deferred field block
    /// (pushlog + gossip + retries) don't fan out duplicate cross-peer
    /// fetches.
    prefetched_dek_cids: Arc<CidSet>,
    /// Field blocks a collection block already read and judged, so the
    /// composite merge uses those bytes instead of reading them again: a link
    /// that passed once must not fail its second read after a sibling
    /// committed.
    pub(crate) judged_field_blocks: Arc<rapidhash::RapidHashMap<Cid, bytes::Bytes>>,
    /// The wake keys of composites merged inside one attempt's transaction, by
    /// CID: the merge computes them while the bytes it judged are at hand, and
    /// the after-commit callback releases them without reading storage again.
    /// Each attempt gets its own map, cleared when it starts, so a discarded
    /// attempt's keys cannot reach another's commit.
    pub(crate) recorded_wakes:
        Arc<kovan_map::HopscotchMap<Cid, Vec<crate::merge::governance::WaitKey>, RandomState>>,
    /// Composites a merge validator deferred, by the CIDs they await.
    pub(crate) deferred: Arc<crate::merge::governance::DeferredMerges>,
    /// Composites a merge validator rejected. A reject rests on present bytes
    /// and never changes, and the block stays in the blockstore's unmerged
    /// set, so without this the governance sweep would re-judge every
    /// rejected composite each tick and, past its budget, never reach a
    /// deferred one. In memory: after a restart each is re-judged once.
    pub(crate) rejected_governed: Arc<CidSet>,
    /// Where composites merged by re-drive are reported, so they take the
    /// same post-merge path as a first-attempt merge.
    redriven_sink:
        Arc<regolith::sync::OnceCell<Arc<dyn crate::merge::governance::RedrivenMergeSink>>>,
    /// The caller a backup import merges for, when it merges for one: every
    /// merge checks inside its transaction that the caller may still import
    /// (`defra.backup.car.import`), so a revoked `backup-import` stops the
    /// import before it commits a document, not one batch later.
    #[cfg(not(target_arch = "wasm32"))]
    import_caller: Option<Arc<defra_core::RequestContext>>,
}

impl Clone for DbMergeHandler {
    fn clone(&self) -> Self {
        Self {
            db: Arc::clone(&self.db),
            blockstore: Arc::clone(&self.blockstore),
            max_merge_depth: self.max_merge_depth,
            history_mode: self.history_mode,
            single_history_turn: self.single_history_turn,
            composite_merge_hook: Arc::clone(&self.composite_merge_hook),
            merged_composites: Arc::clone(&self.merged_composites),
            merged_collections: Arc::clone(&self.merged_collections),
            se_enc_key: Arc::clone(&self.se_enc_key),
            #[cfg(not(target_arch = "wasm32"))]
            se_repusher: Arc::clone(&self.se_repusher),
            kms: Arc::clone(&self.kms),
            retry_decryption_keys: self.retry_decryption_keys.clone(),
            retry_prefetch_requested: self.retry_prefetch_requested.clone(),
            retry_inputs: self.retry_inputs.clone(),
            grant_inputs: self.grant_inputs.clone(),
            prepared_keys: self.prepared_keys.clone(),
            local_keys_only: self.local_keys_only,
            prefetched_dek_cids: Arc::clone(&self.prefetched_dek_cids),
            deferred: Arc::clone(&self.deferred),
            judged_field_blocks: Arc::clone(&self.judged_field_blocks),
            recorded_wakes: Arc::clone(&self.recorded_wakes),
            rejected_governed: Arc::clone(&self.rejected_governed),
            redriven_sink: Arc::clone(&self.redriven_sink),
            #[cfg(not(target_arch = "wasm32"))]
            import_caller: self.import_caller.clone(),
        }
    }
}

impl DbMergeHandler {
    /// The bytes of `cid`, from the field blocks a collection walk already
    /// judged when it judged this one, so a second read cannot fail a link
    /// that passed.
    pub(crate) async fn cached_block_bytes(
        &self,
        cid: &Cid,
    ) -> blockstore::Result<Option<bytes::Bytes>> {
        if let Some(data) = self.judged_field_blocks.get(cid) {
            return Ok(Some(data.clone()));
        }
        self.blockstore.get(cid).await
    }

    /// [`Self::cached_block_bytes`], refusing a block this node does not hold.
    pub(super) async fn cached_block(&self, cid: &Cid) -> std::result::Result<Block, MergeError> {
        let bytes = self
            .cached_block_bytes(cid)
            .await
            .map_err(|error| MergeError::Storage(error.to_string()))?
            .ok_or_else(|| MergeError::Storage(format!("block {cid} not found in blockstore")))?;
        Block::from_dag_cbor(&bytes).map_err(|error| MergeError::BlockDecode(error.to_string()))
    }

    /// Record the wake keys of a composite that merged inside the caller's
    /// transaction, for the after-commit callback.
    pub(crate) fn record_wakes(&self, cid: Cid, keys: Vec<crate::merge::governance::WaitKey>) {
        self.recorded_wakes.insert(cid, keys);
    }

    /// How many composites have wake keys recorded for them.
    #[cfg(test)]
    pub(crate) fn recorded_wake_count(&self) -> usize {
        self.recorded_wakes.len()
    }

    /// Forget the wake keys an earlier attempt recorded: they describe merges
    /// whose transaction was discarded.
    pub(crate) fn clear_wakes(&self) {
        self.recorded_wakes.clear();
    }

    /// This handler with an empty wake-key map of its own, for one attempt.
    pub(crate) fn with_fresh_wakes(&self) -> Self {
        let mut handler = self.clone();
        handler.recorded_wakes = Arc::new(HopscotchMap::with_hasher(RandomState::default()));
        handler
    }

    /// Release a committed composite using the keys from the merge itself.
    /// Paths that did not record keys (such as replace-late chunk merges)
    /// still release all dependency kinds through the normal lookup.
    async fn release_committed_composite(&self, cid: &Cid) {
        if let Some(keys) = self.recorded_wakes.remove(cid) {
            self.release_merged_composite_keys(cid, keys);
        } else {
            self.release_merged_composite(cid, None).await;
        }
    }

    /// A handler that reads the field blocks a collection walk already judged
    /// from `fields` instead of the blockstore.
    fn with_judged_field_blocks(&self, fields: rapidhash::RapidHashMap<Cid, bytes::Bytes>) -> Self {
        let mut handler = self.clone();
        handler.judged_field_blocks = Arc::new(fields);
        handler
    }

    /// Return a driver that commits at most one history page per call.
    /// Callers must reschedule `MergeOutcome::Yielded`; ordinary handlers keep
    /// working on the document's worker, yielding between committed pages.
    pub fn with_single_history_turn(&self) -> Self {
        let mut handler = self.clone();
        handler.single_history_turn = true;
        handler
    }

    pub(super) fn with_retry_decryption_context(
        &self,
        keys: RetryDecryptionKeys,
        prefetch_requested: Arc<AtomicBool>,
    ) -> Self {
        let mut handler = self.clone();
        handler.retry_decryption_keys = Some(keys);
        handler.retry_prefetch_requested = Some(prefetch_requested);
        handler
    }

    pub(super) fn with_retry_inputs(
        &self,
        inputs: Arc<query::prepared::PreparedInputMemo>,
    ) -> Self {
        let mut handler = self.clone();
        handler.retry_inputs = Some(inputs);
        handler
    }

    pub(crate) fn retry_inputs(&self) -> Option<&query::prepared::PreparedInputMemo> {
        self.retry_inputs.as_deref()
    }

    pub(super) fn retry_decryption_keys(&self) -> Option<&RetryDecryptionKeys> {
        self.retry_decryption_keys.as_ref()
    }

    pub(super) fn request_retry_dek_prefetch(&self) -> bool {
        if let Some(requested) = &self.retry_prefetch_requested {
            requested.store(true, std::sync::atomic::Ordering::Release);
            true
        } else {
            false
        }
    }

    pub(super) fn reset_retry_dek_prefetch_request(&self) {
        if let Some(requested) = &self.retry_prefetch_requested {
            requested.store(false, std::sync::atomic::Ordering::Release);
        }
    }

    /// The database handle this merge handler writes through.
    pub fn db(&self) -> &Arc<DB> {
        &self.db
    }

    /// The active collection a block belongs to, by its collection version id,
    /// else by the id its metadata carries. Either id may name a version or
    /// the collection itself: the two are equal for a collection's first
    /// version and differ after a patch, and metadata recovered from a block
    /// carries the version. A version no longer active is looked up in the
    /// store for the collection id it belongs to. A lookup error is an
    /// error, never an absent collection, so the collection guard is never
    /// skipped on one.
    pub(crate) async fn block_collection(
        &self,
        collection_version_id: &str,
        fallback_collection_id: Option<&str>,
    ) -> std::result::Result<Option<Collection>, MergeError> {
        let ids = || std::iter::once(collection_version_id).chain(fallback_collection_id);
        for id in ids() {
            if let Some(collection) = self.db.get_collection_by_version_id(id)? {
                return Ok(Some(collection));
            }
            if let Some(collection) = self.db.find_collection_by_id(id)? {
                return Ok(Some(collection));
            }
        }
        for id in ids() {
            if let Some(stored) = self.db.get_collection_by_version_id_full(id).await? {
                // Prefer the cached entry, which carries index action state,
                // but fall back to the definition just read from the store. A
                // collection can be durably known and absent from the cache,
                // which is keyed by name and so holds one collection per name.
                return Ok(Some(
                    self.db
                        .find_collection_by_id(stored.collection_id())?
                        .unwrap_or(stored),
                ));
            }
        }
        Ok(None)
    }

    /// Collection-definition blocks already merged in this process.
    pub fn merged_collections(&self) -> &MergedCids {
        &self.merged_collections
    }

    pub(crate) fn record_merged_composites<I>(&self, generation: u64, cids: I)
    where
        I: IntoIterator<Item = Cid>,
    {
        record_merged(&self.merged_composites, generation, cids);
    }

    pub(crate) fn record_merged_collections<I>(&self, generation: u64, cids: I)
    where
        I: IntoIterator<Item = Cid>,
    {
        record_merged(&self.merged_collections, generation, cids);
    }

    /// DEK block CIDs whose prefetch has already been spawned.
    pub fn prefetched_dek_cids(&self) -> &Arc<CidSet> {
        &self.prefetched_dek_cids
    }

    /// Create a new database merge handler.
    pub fn new<B>(db: Arc<DB>, blockstore: Arc<B>) -> Self
    where
        B: Blockstore + 'static,
    {
        Self::new_with_max_merge_depth(db, blockstore, DEFAULT_MAX_MERGE_DEPTH)
    }

    /// Create a merge handler with an explicit parent-chain depth limit.
    pub fn new_with_max_merge_depth<B>(
        db: Arc<DB>,
        blockstore: Arc<B>,
        max_merge_depth: usize,
    ) -> Self
    where
        B: Blockstore + 'static,
    {
        Self::new_with_max_merge_depth_erased(
            db,
            DynBlockstore::into_dyn_arc(blockstore),
            max_merge_depth,
        )
    }

    #[cfg_attr(target_arch = "wasm32", allow(clippy::arc_with_non_send_sync))]
    fn new_with_max_merge_depth_erased(
        db: Arc<DB>,
        blockstore: Arc<DynBlockstore>,
        max_merge_depth: usize,
    ) -> Self {
        Self {
            db,
            blockstore,
            max_merge_depth,
            history_mode: false,
            single_history_turn: false,
            composite_merge_hook: Arc::new(regolith::sync::OnceCell::new()),
            merged_composites: Arc::new(HopscotchMap::with_hasher(RandomState::default())),
            merged_collections: Arc::new(HopscotchMap::with_hasher(RandomState::default())),
            se_enc_key: Arc::new(regolith::sync::OnceCell::new()),
            #[cfg(not(target_arch = "wasm32"))]
            se_repusher: Arc::new(regolith::sync::OnceCell::new()),
            kms: Arc::new(regolith::sync::OnceCell::new()),
            retry_decryption_keys: None,
            grant_inputs: None,
            retry_prefetch_requested: None,
            retry_inputs: None,
            prepared_keys: None,
            local_keys_only: false,
            prefetched_dek_cids: Arc::new(cid_set()),
            deferred: Arc::new(Default::default()),
            judged_field_blocks: Arc::new(rapidhash::RapidHashMap::default()),
            recorded_wakes: Arc::new(HopscotchMap::with_hasher(RandomState::default())),
            rejected_governed: Arc::new(cid_set()),
            redriven_sink: Arc::new(regolith::sync::OnceCell::new()),
            #[cfg(not(target_arch = "wasm32"))]
            import_caller: None,
        }
    }

    /// Merge for the caller a backup import runs as: every merge checks in
    /// its own transaction that `caller` may still import, so a revoked
    /// `backup-import` stops the import before it commits a document.
    #[cfg(all(not(target_arch = "wasm32"), any(test, feature = "car-backup")))]
    pub(crate) fn with_import_caller(&self, caller: Arc<defra_core::RequestContext>) -> Self {
        let mut handler = self.clone();
        handler.import_caller = Some(caller);
        handler
    }

    /// Lower the deferred index's capacity, so a test can reach the
    /// at-capacity path without indexing
    /// [`crate::merge::governance::MAX_DEFERRED_COMPOSITES`] composites first.
    /// Nothing in production calls this.
    pub fn set_deferred_capacity(&self, capacity: usize) {
        self.deferred.set_capacity(capacity);
    }

    /// Report composites merged by re-drive to `sink`, which marks them merged
    /// and fans them out as the replication layer does a first-attempt merge.
    pub fn set_redriven_merge_sink(
        &self,
        sink: Arc<dyn crate::merge::governance::RedrivenMergeSink>,
    ) {
        let _ = self.redriven_sink.set(sink);
    }

    pub(crate) fn redriven_merge_sink(
        &self,
    ) -> Option<&Arc<dyn crate::merge::governance::RedrivenMergeSink>> {
        self.redriven_sink.get()
    }

    /// Enforce the same parent-chain depth policy for every merge traversal.
    pub fn ensure_merge_depth(&self, cid: &Cid, depth: usize) -> crate::Result<()> {
        self.ensure_merge_depth_merge(cid, depth)
            .map_err(crate::Error::from)
    }

    pub(crate) fn ensure_merge_depth_merge(
        &self,
        cid: &Cid,
        depth: usize,
    ) -> std::result::Result<(), MergeError> {
        if depth >= self.max_merge_depth {
            return Err(MergeError::depth_exceeded(cid, depth));
        }
        Ok(())
    }

    /// Set the composite merge hook after construction.
    pub fn set_composite_merge_hook(&self, hook: Arc<dyn CompositeMergeHook>) {
        let _ = self.composite_merge_hook.set(hook);
    }

    pub(crate) fn composite_merge_hook(&self) -> Option<&Arc<dyn CompositeMergeHook>> {
        self.composite_merge_hook.get()
    }

    /// Set the SE encryption key for generating artifacts on replicated documents.
    pub fn set_se_enc_key(&self, key: Vec<u8>) {
        let _ = self.se_enc_key.set(Zeroizing::new(key));
    }

    /// Get the SE encryption key, if configured.
    pub(crate) fn se_enc_key(&self) -> Option<&[u8]> {
        self.se_enc_key.get().map(|k| k.as_slice())
    }

    /// Set the SE artifact repusher used to fan artifacts to replicators after a merge commits.
    #[cfg(not(target_arch = "wasm32"))]
    pub fn set_se_repusher(&self, repusher: Arc<dyn crate::merge::SeArtifactRepusher>) {
        let _ = self.se_repusher.set(repusher);
    }

    /// Post-commit action that regenerates this document's SE artifacts and pushes
    /// them to the collection's replicators. `None` when no repusher is wired or the
    /// collection has no encrypted indexes.
    pub(crate) fn se_post_commit_action(
        &self,
        doc_id: &str,
        collection: &CollectionVersion,
    ) -> Option<Box<dyn hook::CompositePostCommitAction>> {
        #[cfg(not(target_arch = "wasm32"))]
        {
            if collection.encrypted_indexes.is_empty() {
                return None;
            }
            let repusher = self.se_repusher.get()?.clone();
            Some(Box::new(se_merge::SeRepushAction::new(
                repusher,
                collection.collection_id.clone(),
                doc_id.to_string(),
            )))
        }
        #[cfg(target_arch = "wasm32")]
        {
            let _ = (doc_id, collection);
            None
        }
    }

    /// Set the KMS service. Routes `decrypt_block_data` through the KMS once set.
    pub fn set_kms(&self, kms: Arc<dyn kms::KmsService>) {
        let _ = self.kms.set(kms);
    }

    /// Get the KMS service, if configured.
    pub(crate) fn kms(&self) -> Option<Arc<dyn kms::KmsService>> {
        self.kms.get().cloned()
    }

    /// Get reference to blockstore.
    pub fn blockstore(&self) -> &Arc<DynBlockstore> {
        &self.blockstore
    }
}
