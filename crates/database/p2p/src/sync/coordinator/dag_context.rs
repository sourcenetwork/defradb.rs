//! Context carried while fetching a DAG before merge.
use std::sync::Arc;

use cid::Cid;
use defra_core::Block as DefraBlock;

use crate::sync::manager::SyncEvent;
use crate::transport::PeerId;
use crate::ExplicitReplayAuthorization;

#[derive(Clone)]
struct CollectionResolver(Arc<dyn crate::sync::head_provider::DocumentHeadProvider>);

impl std::fmt::Debug for CollectionResolver {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str("CollectionResolver")
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct BlockContext {
    pub(crate) collection_id: Option<String>,
}

/// Extract collection context from a block payload. Deltas carry no
/// document identity (Go #4838) — the DocID travels only in the PushLog
/// envelope or is derived from the genesis composite CID at merge time.
pub(crate) fn block_context_from_data(block_data: &[u8]) -> BlockContext {
    let Ok(block) = DefraBlock::from_dag_cbor(block_data) else {
        return BlockContext::default();
    };

    BlockContext {
        collection_id: block.delta.collection_version_id().map(ToString::to_string),
    }
}

#[derive(Clone)]
struct CheckpointReceiver(std::sync::Arc<dyn crate::access::BlockClassifier>);

impl std::fmt::Debug for CheckpointReceiver {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("CheckpointReceiver").finish_non_exhaustive()
    }
}

#[derive(Clone)]
pub(crate) struct DagFetchContext {
    pub(crate) doc_id: String,
    pub(crate) collection_id: String,
    pub(crate) creator: String,
    pub(crate) source_peer: PeerId,
    alternate_providers: Vec<PeerId>,
    pub(crate) is_explicit_replicator: bool,
    explicit_replicator_collections: Option<Vec<String>>,
    collection_resolver: Option<CollectionResolver>,
    pub(crate) explicit_replay_authorization: Option<ExplicitReplayAuthorization>,
    pending_lease: Option<crate::sync::manager::PendingDagLease>,
    peer_permit: crate::sync::DagFetchPeerPermit,
    block_sync_completions: Option<crate::sync::manager::BlockSyncCompletionTracker>,
    rooted_provider_discovery: bool,
    checkpoint_receiver: Option<CheckpointReceiver>,
    /// How many of the alternates are connected peers discovered from the
    /// fetch's own walk; they come first.
    discovered_prefix: usize,
    /// The tracker a fetch looks providers up in, when its caller has one.
    peer_state: Option<Arc<crate::sync::peer_state::PeerStateTracker>>,
    /// Blocks of this document held here with their whole closures, named to
    /// providers so they leave out history this node already holds.
    haves: Vec<Cid>,
    /// Blocks of this document held here without their whole closures,
    /// named so providers walk through them without sending them.
    present: Vec<Cid>,
    /// Once a root-named reply lands Complete or Partial, later requests of
    /// this fetch ask for the missing frontier at a cut instead: a capped
    /// root-named reply would make them traverse the same prefix again. A
    /// shed, deferred, size-limited or failed window leaves the flag clear so
    /// the retry or next provider can still name the root.
    rooted_frontier_only: bool,
}

impl DagFetchContext {
    pub(crate) fn new(
        doc_id: String,
        collection_id: String,
        creator: String,
        source_peer: PeerId,
    ) -> Self {
        Self {
            doc_id,
            collection_id,
            creator,
            source_peer,
            alternate_providers: Vec::new(),
            is_explicit_replicator: false,
            explicit_replicator_collections: None,
            collection_resolver: None,
            explicit_replay_authorization: None,
            pending_lease: None,
            peer_permit: Default::default(),
            block_sync_completions: None,
            rooted_provider_discovery: false,
            checkpoint_receiver: None,
            peer_state: None,
            discovered_prefix: 0,
            haves: Vec::new(),
            present: Vec::new(),
            rooted_frontier_only: false,
        }
    }

    pub(crate) fn with_checkpoint_receiver(
        mut self,
        classifier: std::sync::Arc<dyn crate::access::BlockClassifier>,
    ) -> Self {
        if classifier.receives_checkpoints() {
            self.checkpoint_receiver = Some(CheckpointReceiver(classifier));
        }
        self
    }

    pub(crate) fn checkpoint_receiver(&self) -> Option<&dyn crate::access::BlockClassifier> {
        self.checkpoint_receiver
            .as_ref()
            .map(|receiver| receiver.0.as_ref())
    }

    pub(crate) fn with_haves(mut self, haves: Vec<Cid>) -> Self {
        self.haves = haves;
        self
    }

    pub(crate) fn with_collection_resolver(
        mut self,
        provider: Arc<dyn crate::sync::head_provider::DocumentHeadProvider>,
    ) -> Self {
        self.collection_resolver = Some(CollectionResolver(provider));
        self
    }

    pub(crate) async fn resolve_collection_from_block(
        &mut self,
        data: &[u8],
    ) -> crate::error::Result<()> {
        let Some(resolver) = self.collection_resolver.as_ref() else {
            self.fill_missing_from_block(data);
            return Ok(());
        };
        let version = block_context_from_data(data)
            .collection_id
            .unwrap_or_default();
        let stable = if version.is_empty() {
            None
        } else {
            resolver.0.collection_id_for_version(&version).await?
        };
        if let Some(stable) = stable.filter(|id| !id.is_empty()) {
            self.set_collection_id(stable);
        } else {
            if self.collection_id.is_empty() {
                self.collection_id = version;
            }
            // An unknown definition can still be merged, but proves no grant.
            self.is_explicit_replicator = false;
        }
        Ok(())
    }

    pub(crate) fn haves(&self) -> &[Cid] {
        &self.haves
    }

    pub(crate) fn with_held(mut self, held: crate::message::HeldCids) -> Self {
        self.haves = held.haves;
        self.present = held.present;
        self
    }

    pub(crate) fn present(&self) -> &[Cid] {
        &self.present
    }

    pub(crate) fn rooted_frontier_only(&self) -> bool {
        self.rooted_frontier_only
    }

    pub(crate) fn set_rooted_frontier_only(&mut self) {
        self.rooted_frontier_only = true;
    }

    pub(crate) fn held(&self) -> crate::message::HeldCids {
        crate::message::HeldCids {
            haves: self.haves.clone(),
            present: self.present.clone(),
        }
    }

    pub(crate) fn with_alternate_providers(mut self, providers: Vec<PeerId>) -> Self {
        self.alternate_providers.clear();
        for peer in providers {
            if peer != self.source_peer && !self.alternate_providers.contains(&peer) {
                self.alternate_providers.push(peer);
            }
            if self.alternate_providers.len()
                == crate::sync::pending_store::MAX_PENDING_DAG_ALTERNATE_PROVIDERS
            {
                break;
            }
        }
        self
    }

    /// Ordered fetch providers: the announcing peer first, then alternates.
    /// The peer tracker, so the fetch can find providers from its own walk.
    pub(crate) fn with_peer_state(
        mut self,
        peer_state: Arc<crate::sync::peer_state::PeerStateTracker>,
    ) -> Self {
        self.peer_state = Some(peer_state);
        self
    }

    /// Peers known to hold any of `cids`, from the tracker the caller set.
    pub(crate) fn providers_for(&self, cids: &[Cid]) -> Vec<PeerId> {
        let Some(peer_state) = &self.peer_state else {
            return Vec::new();
        };
        let mut seen: Vec<PeerId> = Vec::new();
        for cid in cids {
            for peer in peer_state.peers_with_cid(cid) {
                let peer = PeerId::new(peer);
                if !seen.contains(&peer) {
                    seen.push(peer);
                }
            }
        }
        seen
    }

    /// Keep one discovered provider as a candidate, after the source peer.
    pub(crate) fn with_discovered_provider(mut self, peer: PeerId) -> Self {
        // Live evidence outranks a fallback: a connected peer that advertised
        // an absent link is kept ahead of an alternate that has not answered,
        // so a rotation full of offline alternates cannot hide it.
        let limit = crate::sync::pending_store::MAX_PENDING_DAG_ALTERNATE_PROVIDERS;
        if peer == self.source_peer {
            return self;
        }
        // Promote a peer already known as a fallback rather than appending it
        // again: live evidence must not be displaced by an unanswered one.
        match self
            .alternate_providers
            .iter()
            .position(|known| *known == peer)
        {
            Some(index) if index < self.discovered_prefix => {}
            Some(index) => {
                let promoted = self.alternate_providers.remove(index);
                let at = self.discovered_prefix.min(self.alternate_providers.len());
                self.alternate_providers.insert(at, promoted);
                self.discovered_prefix = (self.discovered_prefix + 1).min(limit);
            }
            None => {
                let at = self.discovered_prefix.min(self.alternate_providers.len());
                self.alternate_providers.insert(at, peer);
                self.discovered_prefix = (self.discovered_prefix + 1).min(limit);
            }
        }
        // Displace the lowest-priority fallback rather than grow the rotation.
        self.alternate_providers.truncate(limit);
        self
    }

    pub(crate) fn providers(&self) -> Vec<PeerId> {
        let mut providers = Vec::with_capacity(1 + self.alternate_providers.len());
        providers.push(self.source_peer.clone());
        providers.extend(self.alternate_providers.iter().cloned());
        providers
    }

    pub(crate) fn with_explicit_replicator(mut self, is_explicit_replicator: bool) -> Self {
        self.is_explicit_replicator = is_explicit_replicator;
        self
    }

    pub(crate) fn with_explicit_replicator_collections(mut self, collections: Vec<String>) -> Self {
        self.explicit_replicator_collections = Some(collections);
        self.refresh_explicit_replicator_from_collection();
        self
    }

    pub(crate) fn with_explicit_replay_authorization(
        mut self,
        authorization: Option<ExplicitReplayAuthorization>,
    ) -> Self {
        self.explicit_replay_authorization = authorization;
        self
    }

    pub(crate) fn with_pending_lease(
        mut self,
        lease: crate::sync::manager::PendingDagLease,
    ) -> Self {
        self.pending_lease = Some(lease);
        self
    }

    /// The source peer's permit the retry clock took with this fetch's slot.
    pub(crate) fn with_peer_permit(mut self, permit: crate::sync::DagFetchPeerPermit) -> Self {
        self.peer_permit = permit;
        self
    }

    pub(crate) fn take_peer_permit(&mut self) -> Option<regolith::sync::OwnedSemaphorePermit> {
        self.peer_permit.take()
    }

    /// Whether the per-root retry clock dispatched this fetch and owns its retries.
    pub(crate) fn is_clock_owned(&self) -> bool {
        self.pending_lease.is_some()
    }

    /// End a clock-dispatched attempt: the clock re-arms its root and `sample`
    /// feeds its estimates (see `PendingDagLease::finish_attempt`). A
    /// reply-driven fetch has no lease, retries in place and never touches the
    /// clock, so this is a no-op for it.
    pub(crate) fn finish_clock_attempt(
        &self,
        end: super::dag_fetcher::FetchTaskEnd,
        sample: crate::sync::arbitration::AttemptSample,
    ) {
        use super::dag_fetcher::FetchTaskEnd;
        let Some(lease) = &self.pending_lease else {
            return;
        };
        match end {
            FetchTaskEnd::Contended => lease.return_contended(),
            FetchTaskEnd::Settled | FetchTaskEnd::Preempted => {
                lease.finish_attempt(end == FetchTaskEnd::Preempted, sample);
            }
        }
    }

    /// Count a clock-dispatched attempt that left the DAG incomplete; see
    /// `PendingDagLease::record_incomplete_attempt`.
    pub(crate) fn record_incomplete_attempt(&self) -> Option<u32> {
        self.pending_lease
            .as_ref()
            .and_then(crate::sync::manager::PendingDagLease::record_incomplete_attempt)
    }

    pub(crate) fn is_current(&self) -> bool {
        self.pending_lease
            .as_ref()
            .is_none_or(|lease| lease.is_current())
    }

    pub(crate) fn with_block_sync_completions(
        mut self,
        tracker: crate::sync::manager::BlockSyncCompletionTracker,
    ) -> Self {
        self.block_sync_completions = Some(tracker);
        self
    }

    pub(crate) fn with_rooted_provider_discovery(mut self) -> Self {
        self.rooted_provider_discovery = true;
        self
    }

    pub(crate) fn needs_rooted_provider_discovery(&self) -> bool {
        self.rooted_provider_discovery
    }

    pub(crate) fn track_block_sync(
        &self,
        query_id: crate::QueryId,
    ) -> Option<crate::rt::oneshot::Receiver<crate::sync::manager::FetchCompletion>> {
        self.block_sync_completions
            .as_ref()
            .map(|tracker| tracker.register(query_id))
    }

    pub(crate) fn cancel_block_sync_tracking(&self, query_id: crate::QueryId) {
        if let Some(tracker) = &self.block_sync_completions {
            tracker.cancel(query_id);
        }
    }

    pub(crate) fn fill_missing_from_block(&mut self, block_data: &[u8]) {
        let block_context = block_context_from_data(block_data);
        if self.collection_id.is_empty() {
            if let Some(collection_id) = block_context.collection_id {
                self.collection_id = collection_id;
            }
        }
        self.refresh_explicit_replicator_from_collection();
    }

    pub(crate) fn set_collection_id(&mut self, collection_id: String) {
        self.collection_id = collection_id;
        self.refresh_explicit_replicator_from_collection();
    }

    /// Derive the document identity from a genesis composite block CID when
    /// it is not otherwise known (Go #4838). Used on the branchable-collection
    /// sync path, where blocks arrive without a per-document PushLog envelope.
    pub(crate) fn fill_missing_doc_id_from_genesis(&mut self, cid: &Cid, block_data: &[u8]) {
        if !self.doc_id.is_empty() {
            return;
        }
        let Ok(block) = DefraBlock::from_dag_cbor(block_data) else {
            return;
        };
        let is_genesis_composite = matches!(block.delta, defra_core::CrdtDelta::Composite(_))
            && block.heads.as_ref().is_none_or(Vec::is_empty);
        if is_genesis_composite {
            self.doc_id = document::DocID::new_v0(*cid).to_string();
        }
    }

    fn refresh_explicit_replicator_from_collection(&mut self) {
        let Some(collections) = &self.explicit_replicator_collections else {
            return;
        };
        self.is_explicit_replicator = !self.collection_id.is_empty()
            && collections
                .iter()
                .any(|collection_id| collection_id == &self.collection_id);
    }

    pub(crate) fn into_dag_ready(self, root_cid: Cid) -> SyncEvent {
        SyncEvent::DagReady {
            root_cid,
            doc_id: self.doc_id,
            collection_id: self.collection_id,
            creator: self.creator,
            sender_peer: Some(self.source_peer.to_string()),
            is_explicit_replicator: self.is_explicit_replicator,
            explicit_replay_authorization: self.explicit_replay_authorization,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn context(collection_id: &str) -> DagFetchContext {
        DagFetchContext::new(
            "doc".to_string(),
            collection_id.to_string(),
            "creator".to_string(),
            crate::transport::PeerId::new("peer".to_string()),
        )
    }

    /// A blank collection is filled from the block, which is how the fetch path
    /// learns a document's collection when its envelope named none.
    #[test]
    fn a_blank_collection_is_filled_from_the_block() {
        use defra_core::{Block, CrdtDelta, LwwDeltaPayload};
        let data = Block::new(
            CrdtDelta::Lww(LwwDeltaPayload {
                field_name: "f".to_string(),
                priority: 1,
                collection_version_id: "V2".to_string(),
                data: b"v".to_vec(),
            }),
            vec![],
            vec![],
        )
        .to_dag_cbor()
        .expect("encode");

        let mut context = context("");
        context.fill_missing_from_block(&data);
        assert_eq!(context.collection_id, "V2");
    }

    /// A collection the caller already knows is not replaced by the block's
    /// version id: after a schema patch those differ, and overwriting would
    /// lose the stable identity the grant and the merge are keyed on.
    #[test]
    fn a_known_collection_survives_a_blocks_version_id() {
        use defra_core::{Block, CrdtDelta, LwwDeltaPayload};
        let data = Block::new(
            CrdtDelta::Lww(LwwDeltaPayload {
                field_name: "f".to_string(),
                priority: 1,
                collection_version_id: "V2".to_string(),
                data: b"v".to_vec(),
            }),
            vec![],
            vec![],
        )
        .to_dag_cbor()
        .expect("encode");

        let mut context = context("A").with_explicit_replicator_collections(vec!["A".to_string()]);
        context.fill_missing_from_block(&data);
        assert_eq!(context.collection_id, "A", "the stable identity survives");
        assert!(
            context.is_explicit_replicator,
            "the grant for A is not cleared by a patched version id"
        );
    }
}
