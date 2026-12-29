//! Event types for the DefraDB event bus.

use bytes::Bytes;
use cid::Cid;
use defra_core::ActionExecution;

/// Event names that can be subscribed to.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum EventName {
    /// Subscribe to all events.
    WildCard,
    /// Document update event (create, update, delete).
    Update,
    /// P2P merge started event.
    Merge,
    /// P2P merge completed event.
    MergeComplete,
    /// Replicator configuration completed (initial docs pushed).
    ReplicatorCompleted,
    /// A peer joined or left a topic this node holds.
    TopicPeerEvent,
    /// A transport connection to a peer opened or closed.
    PeerConnection,
    /// pinc: a peer list from a peer was read and every discovery dial it
    /// scheduled has settled.
    PeersLearned,
    /// SE artifact received after merge (encrypted index document).
    SEArtifactReceived,
    /// ACP light client advanced to a new finalized header.
    AcpHeightAdvanced,
    /// ACP light client invalidated cached entries after a root change.
    AcpCacheInvalidated,
    /// A Vera takeover was checked: what was applied again, owed again, and
    /// what could not be restored.
    AcpTakeoverReconciled,
    /// A pending-DAG root was quarantined after a deterministic merge
    /// rejection (#1128) — the operator-facing forensics signal.
    PendingDagQuarantined,
    /// A long-running database action changed state.
    ActionExecution,
    /// A merge resolved a unique-index collision between two documents.
    UniqueIndexConflict,
    /// A gossip head refused at admission was dropped with its deferral
    /// budget full (#2489): the document will not arrive unless resynced.
    P2PGossipHeadDropped,
    /// A committed write's gossip announcement was dropped (waited past its
    /// deadline for broadcast room or a slot, or failed to publish): peers
    /// that only follow gossip will not get the write unless it is resynced.
    P2PBroadcastDropped,
    /// The remote ACP provider refused, for good, a relationship change this
    /// node owed it: the change is parked as refused, or removed when its
    /// actor was not checked when it was staged.
    AcpOwedChangeRefused,
}

impl EventName {
    /// Check if this event name matches another (considering wildcards).
    pub fn matches(&self, other: &EventName) -> bool {
        match (self, other) {
            (EventName::WildCard, _) | (_, EventName::WildCard) => true,
            _ => self == other,
        }
    }
}

impl std::fmt::Display for EventName {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            EventName::WildCard => write!(f, "*"),
            EventName::Update => write!(f, "update"),
            EventName::Merge => write!(f, "merge"),
            EventName::MergeComplete => write!(f, "merge-complete"),
            EventName::ReplicatorCompleted => write!(f, "replicator-completed"),
            EventName::TopicPeerEvent => write!(f, "topic-peer-event"),
            EventName::PeerConnection => write!(f, "peer-connection"),
            EventName::PeersLearned => write!(f, "peers-learned"),
            EventName::SEArtifactReceived => write!(f, "se-artifact-received"),
            EventName::AcpHeightAdvanced => write!(f, "acp-height-advanced"),
            EventName::AcpCacheInvalidated => write!(f, "acp-cache-invalidated"),
            EventName::AcpTakeoverReconciled => write!(f, "acp-takeover-reconciled"),
            EventName::PendingDagQuarantined => write!(f, "pending-dag-quarantined"),
            EventName::ActionExecution => write!(f, "action-execution"),
            EventName::UniqueIndexConflict => write!(f, "unique-index-conflict"),
            EventName::P2PGossipHeadDropped => write!(f, "p2p-gossip-head-dropped"),
            EventName::P2PBroadcastDropped => write!(f, "p2p-broadcast-dropped"),
            EventName::AcpOwedChangeRefused => write!(f, "acp-owed-change-refused"),
        }
    }
}

/// P2P merge complete event data.
#[derive(Debug, Clone)]
pub struct MergeCompleteData {
    /// Document ID that was merged.
    pub doc_id: String,
    /// Document ID used for authorization when this is a collection-level event.
    pub subject_doc_id: Option<String>,
    /// CID of the merged block.
    pub cid: Cid,
    /// Collection ID the document belongs to.
    pub collection_id: String,
    /// Peer ID that sent this block.
    pub by_peer: String,
}

/// A peer joining or leaving a topic this node holds.
#[derive(Debug, Clone)]
pub struct TopicPeerEventData {
    /// The peer ID that joined or left.
    pub peer_id: String,
    /// The topic name.
    pub topic: String,
    /// "JOINED" or "LEFT".
    pub event_type: String,
}

/// Peer connection event data.
#[derive(Debug, Clone)]
pub struct PeerConnectionData {
    /// The peer ID whose connection changed.
    pub peer_id: String,
    /// True when the connection opened, false when it closed.
    pub connected: bool,
}

/// A peer list one peer sent was read, and every discovery dial it scheduled
/// has landed, failed or been skipped (pinc peer exchange).
#[derive(Debug, Clone)]
pub struct PeersLearnedData {
    /// The peer whose list was read.
    pub peer_id: String,
}

/// SE artifact received event data.
#[derive(Debug, Clone)]
pub struct SEArtifactReceivedData {
    /// Document ID the artifact is for.
    pub doc_id: String,
}

/// A gossip head this node refused at admission and could not keep (#2489):
/// the peer it came from and the root it announced, so an application can
/// resync the document from that peer.
#[derive(Debug, Clone)]
pub struct P2PGossipHeadDroppedData {
    /// The peer whose announcement was dropped.
    pub peer_id: String,
    /// CID of the dropped root block.
    pub cid: Cid,
    /// Document ID, if known.
    pub doc_id: String,
    /// Collection ID.
    pub collection_id: String,
}

/// A committed write whose gossip announcement this node dropped because a
/// wait deadline passed (#2489) or the publish failed: the root it would have
/// announced, so an application can resync it.
#[derive(Debug, Clone)]
pub struct P2PBroadcastDroppedData {
    /// CID of the root block that was not announced.
    pub cid: Cid,
    /// Document ID, empty for a collection block.
    pub doc_id: String,
    /// Collection ID.
    pub collection_id: String,
}

/// Pending-DAG quarantine event data (#1128).
///
/// Emitted when a pending-DAG root is quarantined after a deterministic
/// merge rejection: the block is left unmerged and will not be re-driven
/// locally. This is distinct from `MergeComplete` — the document did NOT
/// merge — so fleet alerting can distinguish "caught up" from "stuck
/// forever on bad content" without misreading a quarantine as a success.
#[derive(Debug, Clone)]
pub struct PendingDagQuarantinedData {
    /// CID of the quarantined root block.
    pub cid: Cid,
    /// Document ID, if known.
    pub doc_id: String,
    /// Collection ID, if known.
    pub collection_id: String,
    /// Human-readable rejection reason (e.g. unique-index violation).
    pub reason: String,
}

/// A relationship change owed to the remote ACP provider that it refused for
/// good. Later changes of the same relationship wait behind a parked one;
/// changes of other relationships go on.
#[derive(Debug, Clone)]
pub struct AcpOwedChangeRefusedData {
    /// The change's place in the node's queue of owed changes.
    pub seq: u64,
    /// The DID the change was made as.
    pub actor: String,
    pub policy_id: String,
    pub resource: String,
    pub object_id: String,
    pub relation: String,
    /// The relationship's subject, as the permission engine writes it.
    pub subject: String,
    /// `true` for a delete, `false` for an add.
    pub delete: bool,
    /// `true` for a transfer of the object to another owner: `relation` is
    /// `owner`, `subject` the new owner, and `actor` the owner it stays with.
    pub transfer: bool,
    /// The provider's words.
    pub reason: String,
    /// Whether the change stays parked as refused; `false` when it was
    /// removed because its actor was not checked when it was staged.
    pub parked: bool,
}

/// A merge found two documents holding the same unique-index value. Both are
/// kept; the smallest public DocID holds the entry on every replica, and the
/// other stays readable by scans but is not indexed for that value.
#[derive(Debug, Clone)]
pub struct UniqueIndexConflictData {
    /// Collection both documents belong to.
    pub collection_id: String,
    /// Name of the unique index.
    pub index: String,
    /// Document that holds the index entry.
    pub winner_doc_id: String,
    /// Document left out of the index for the conflicting value.
    pub unindexed_doc_id: String,
}

/// ACP light client height advancement event data.
#[derive(Debug, Clone)]
pub struct AcpHeightAdvancedData {
    /// Latest finalized height observed by the ACP light client.
    pub height: u64,
    /// Latest finalized ACP module state root.
    pub module_state_root: String,
}

/// ACP light client cache invalidation event data.
#[derive(Debug, Clone)]
pub struct AcpCacheInvalidatedData {
    /// Height at which the new module state root was observed.
    pub height: u64,
    /// New ACP module state root.
    pub module_state_root: String,
    /// Previous ACP module state root.
    pub previous_root: String,
    /// Number of cache entries invalidated for the old root.
    pub entries_invalidated: usize,
}

/// One submission reported by a Vera takeover reconciliation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AcpTakeoverSubmission {
    /// `registration`, `relationship`, `policy-creation`, `archive`, or
    /// `transfer`, whose `relation` is `owner` and whose `subject` is the
    /// new owner.
    pub kind: String,
    pub policy_id: String,
    pub resource: String,
    pub object: String,
    /// The relationship changed, for a relationship.
    pub relation: Option<String>,
    /// The relationship's subject, for a relationship.
    pub subject: Option<String>,
    /// `Some(true)` adds and `Some(false)` deletes a relationship.
    pub add: Option<bool>,
    /// The DID the request acted as, when its delegation named one.
    pub actor: Option<String>,
}

/// One submission a takeover voided that could not be restored.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AcpTakeoverUnrestorable {
    /// `policy-creation`. A refused archive is owed again instead.
    pub kind: String,
    pub policy_id: String,
    pub resource: String,
    pub object: String,
    /// The DID the request acted as, when its delegation named one: the
    /// creator of a lost policy.
    pub actor: Option<String>,
    /// Why the effect could not be restored.
    pub reason: String,
}

/// The outcome of following a Vera term after a takeover.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AcpTakeoverReconciledData {
    /// The term checked.
    pub term: u64,
    /// The height at or below which the term keeps the old chain, from the
    /// certificate of `term`.
    pub cut_height: u64,
    /// The block at the cut, as `0x…`.
    pub cut_block: String,
    /// Why the check failed closed, when it did: the node then refuses every
    /// Vera decision, and the lists hold what the check had learnt when it
    /// stopped. `None` for a term that was checked.
    pub closed: Option<String>,
    /// Submissions sent again and held again.
    pub applied_again: Vec<AcpTakeoverSubmission>,
    /// Submissions the outbox owes again, pending when the event is published.
    pub owed_again: Vec<AcpTakeoverSubmission>,
    /// Submissions whose effect could not be restored.
    pub unrestorable: Vec<AcpTakeoverUnrestorable>,
}

/// Document update event data.
#[derive(Debug, Clone)]
pub struct Update {
    /// Document ID that was updated.
    pub doc_id: String,
    /// Document ID used for authorization when this is a collection-level event.
    pub subject_doc_id: Option<String>,
    /// CID of the update block.
    pub cid: Cid,
    /// Collection ID (collection version ID) the document belongs to.
    pub collection_id: String,
    /// Stable collection identity for current-state observations. Raw events keep
    /// their existing collection/version identifier; merges resolve this identity
    /// from the installed collection rather than from a transport claim. Read it
    /// through [`Update::observation_collection_id`], which falls back to
    /// `collection_id` for producers that set none.
    observation_collection_id: Option<String>,
    /// Serialized block data.
    pub block: Bytes,
    /// Whether this is a retry of a previously failed operation.
    pub is_retry: bool,
    /// Whether this update came from P2P relay (vs local mutation).
    pub is_relay: bool,
    /// The tag of the client whose request made this change
    /// ([`defra_core::RequestContext::origin`]); `None` for a change no
    /// tagged request made here, such as one merged from a peer.
    pub origin: Option<String>,
}

impl Update {
    /// Create a new Update event.
    pub fn new(
        doc_id: String,
        cid: Cid,
        collection_id: String,
        block: impl Into<Bytes>,
        is_retry: bool,
        is_relay: bool,
    ) -> Self {
        Self {
            doc_id,
            subject_doc_id: None,
            cid,
            collection_id,
            observation_collection_id: None,
            block: block.into(),
            is_retry,
            is_relay,
            origin: None,
        }
    }

    /// Bind the stable installed collection without changing the raw event's
    /// version identifier, CID, payload or authorization subject.
    pub fn with_observation_collection_id(mut self, collection_id: String) -> Self {
        self.observation_collection_id = Some(collection_id);
        self
    }

    /// The CID of the commit that made the change; `None` for a `@dagless`
    /// document, which has no commits: its event carries no block.
    pub fn commit(&self) -> Option<&Cid> {
        (!self.block.is_empty()).then_some(&self.cid)
    }

    /// Tag the event with the origin of the request that made the change.
    pub fn with_origin(mut self, origin: Option<String>) -> Self {
        self.origin = origin;
        self
    }

    /// Local producers already publish stable IDs. Legacy producers retain that
    /// behavior when no separate observation identity is supplied.
    pub fn observation_collection_id(&self) -> &str {
        self.observation_collection_id
            .as_deref()
            .unwrap_or(&self.collection_id)
    }

    /// Create a new Update event with an internal authorization subject document ID.
    pub fn new_with_subject_doc_id(
        doc_id: String,
        subject_doc_id: String,
        cid: Cid,
        collection_id: String,
        block: impl Into<Bytes>,
        is_retry: bool,
        is_relay: bool,
    ) -> Self {
        Self {
            doc_id,
            subject_doc_id: Some(subject_doc_id),
            cid,
            collection_id,
            observation_collection_id: None,
            block: block.into(),
            is_retry,
            is_relay,
            origin: None,
        }
    }
}

/// Outcome of scheduling initial replay for one replicator installation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReplicatorCompletedData {
    pub peer_id: String,
    pub collections: Vec<String>,
    pub skipped: bool,
    /// A replay-level failure, not an acknowledgement of remote delivery.
    pub error: Option<String>,
}

/// Message wrapper for events.
#[derive(Debug, Clone)]
pub struct Message {
    /// The event name/type.
    pub name: EventName,
    /// The event data (if any).
    pub data: MessageData,
}

/// Event data variants.
#[derive(Debug, Clone)]
#[non_exhaustive]
pub enum MessageData {
    /// No data (for simple signals).
    None,
    /// Document update data.
    Update(Update),
    /// P2P merge complete data.
    MergeComplete(MergeCompleteData),
    /// Replicator completed signal (initial docs pushed).
    ReplicatorCompleted,
    /// Completion of a particular replicator installation.
    ReplicatorCompletedWithData(ReplicatorCompletedData),
    /// A peer joined or left a topic this node holds.
    TopicPeerEvent(TopicPeerEventData),
    /// Peer connection opened or closed.
    PeerConnection(PeerConnectionData),
    /// A peer's list was read and its discovery dials settled.
    PeersLearned(PeersLearnedData),
    /// SE artifact received after merge.
    SEArtifactReceived(SEArtifactReceivedData),
    /// ACP light client finalized height advanced.
    AcpHeightAdvanced(AcpHeightAdvancedData),
    /// ACP light client cache invalidated after a root change.
    AcpCacheInvalidated(AcpCacheInvalidatedData),
    /// A Vera takeover's replay was reconciled.
    AcpTakeoverReconciled(AcpTakeoverReconciledData),
    /// Pending-DAG root quarantined after a deterministic merge rejection.
    PendingDagQuarantined(PendingDagQuarantinedData),
    /// Long-running database action changed state.
    ActionExecution(ActionExecution),
    /// Unique-index collision resolved during a merge.
    UniqueIndexConflict(UniqueIndexConflictData),
    /// A refused gossip head was dropped.
    P2PGossipHeadDropped(P2PGossipHeadDroppedData),
    /// A committed write's gossip announcement was dropped.
    P2PBroadcastDropped(P2PBroadcastDroppedData),
    /// The remote ACP provider refused an owed relationship change.
    AcpOwedChangeRefused(AcpOwedChangeRefusedData),
}

impl Message {
    /// Create a new Update message.
    pub fn update(update: Update) -> Self {
        Self {
            name: EventName::Update,
            data: MessageData::Update(update),
        }
    }

    /// Create a new Merge message (signal only, no data).
    pub fn merge() -> Self {
        Self {
            name: EventName::Merge,
            data: MessageData::None,
        }
    }

    /// Create a new MergeComplete message with data.
    pub fn merge_complete(data: MergeCompleteData) -> Self {
        Self {
            name: EventName::MergeComplete,
            data: MessageData::MergeComplete(data),
        }
    }

    /// Create a new ReplicatorCompleted message (signal).
    pub fn replicator_completed() -> Self {
        Self {
            name: EventName::ReplicatorCompleted,
            data: MessageData::ReplicatorCompleted,
        }
    }

    pub fn replicator_completed_with_data(data: ReplicatorCompletedData) -> Self {
        Self {
            name: EventName::ReplicatorCompleted,
            data: MessageData::ReplicatorCompletedWithData(data),
        }
    }

    pub fn as_replicator_completed(&self) -> Option<&ReplicatorCompletedData> {
        match &self.data {
            MessageData::ReplicatorCompletedWithData(data) => Some(data),
            _ => None,
        }
    }

    /// Create a new TopicPeerEvent message.
    pub fn topic_peer_event(data: TopicPeerEventData) -> Self {
        Self {
            name: EventName::TopicPeerEvent,
            data: MessageData::TopicPeerEvent(data),
        }
    }

    /// Create a new PeerConnection message.
    pub fn peer_connection(data: PeerConnectionData) -> Self {
        Self {
            name: EventName::PeerConnection,
            data: MessageData::PeerConnection(data),
        }
    }

    /// Create a new PeersLearned message.
    pub fn peers_learned(data: PeersLearnedData) -> Self {
        Self {
            name: EventName::PeersLearned,
            data: MessageData::PeersLearned(data),
        }
    }

    /// Create a new SEArtifactReceived message.
    pub fn se_artifact_received(data: SEArtifactReceivedData) -> Self {
        Self {
            name: EventName::SEArtifactReceived,
            data: MessageData::SEArtifactReceived(data),
        }
    }

    /// Create a new ACP height advanced message.
    pub fn acp_height_advanced(data: AcpHeightAdvancedData) -> Self {
        Self {
            name: EventName::AcpHeightAdvanced,
            data: MessageData::AcpHeightAdvanced(data),
        }
    }

    /// Create a new ACP cache invalidated message.
    pub fn acp_cache_invalidated(data: AcpCacheInvalidatedData) -> Self {
        Self {
            name: EventName::AcpCacheInvalidated,
            data: MessageData::AcpCacheInvalidated(data),
        }
    }

    /// Create a new Vera takeover reconciliation message.
    pub fn acp_takeover_reconciled(data: AcpTakeoverReconciledData) -> Self {
        Self {
            name: EventName::AcpTakeoverReconciled,
            data: MessageData::AcpTakeoverReconciled(data),
        }
    }

    /// Create a new PendingDagQuarantined message.
    pub fn pending_dag_quarantined(data: PendingDagQuarantinedData) -> Self {
        Self {
            name: EventName::PendingDagQuarantined,
            data: MessageData::PendingDagQuarantined(data),
        }
    }

    /// Create a new AcpOwedChangeRefused message.
    pub fn acp_owed_change_refused(data: AcpOwedChangeRefusedData) -> Self {
        Self {
            name: EventName::AcpOwedChangeRefused,
            data: MessageData::AcpOwedChangeRefused(data),
        }
    }

    /// Create a new UniqueIndexConflict message.
    pub fn unique_index_conflict(data: UniqueIndexConflictData) -> Self {
        Self {
            name: EventName::UniqueIndexConflict,
            data: MessageData::UniqueIndexConflict(data),
        }
    }

    /// Create a new P2PGossipHeadDropped message.
    pub fn p2p_gossip_head_dropped(data: P2PGossipHeadDroppedData) -> Self {
        Self {
            name: EventName::P2PGossipHeadDropped,
            data: MessageData::P2PGossipHeadDropped(data),
        }
    }

    /// Create a new P2PBroadcastDropped message.
    pub fn p2p_broadcast_dropped(data: P2PBroadcastDroppedData) -> Self {
        Self {
            name: EventName::P2PBroadcastDropped,
            data: MessageData::P2PBroadcastDropped(data),
        }
    }

    /// Create a new ActionExecution message.
    pub fn action_execution(data: ActionExecution) -> Self {
        Self {
            name: EventName::ActionExecution,
            data: MessageData::ActionExecution(data),
        }
    }

    /// Get the SEArtifactReceivedData if this is an SEArtifactReceived message.
    pub fn as_se_artifact_received(&self) -> Option<&SEArtifactReceivedData> {
        match &self.data {
            MessageData::SEArtifactReceived(d) => Some(d),
            _ => None,
        }
    }

    /// Get the TopicPeerEventData if this is a TopicPeerEvent message.
    pub fn as_topic_peer_event(&self) -> Option<&TopicPeerEventData> {
        match &self.data {
            MessageData::TopicPeerEvent(d) => Some(d),
            _ => None,
        }
    }

    /// Get the PeerConnectionData if this is a PeerConnection message.
    pub fn as_peer_connection(&self) -> Option<&PeerConnectionData> {
        match &self.data {
            MessageData::PeerConnection(d) => Some(d),
            _ => None,
        }
    }

    /// Get the Update data if this is an Update message.
    pub fn as_update(&self) -> Option<&Update> {
        match &self.data {
            MessageData::Update(u) => Some(u),
            _ => None,
        }
    }

    /// Get the MergeCompleteData if this is a MergeComplete message.
    pub fn as_merge_complete(&self) -> Option<&MergeCompleteData> {
        match &self.data {
            MessageData::MergeComplete(d) => Some(d),
            _ => None,
        }
    }

    /// Get the AcpHeightAdvancedData if this is an ACP height advanced message.
    pub fn as_acp_height_advanced(&self) -> Option<&AcpHeightAdvancedData> {
        match &self.data {
            MessageData::AcpHeightAdvanced(d) => Some(d),
            _ => None,
        }
    }

    /// Get the AcpCacheInvalidatedData if this is an ACP cache invalidated message.
    pub fn as_acp_cache_invalidated(&self) -> Option<&AcpCacheInvalidatedData> {
        match &self.data {
            MessageData::AcpCacheInvalidated(d) => Some(d),
            _ => None,
        }
    }

    /// Get the AcpTakeoverReconciledData if this is an ACP takeover reconciliation message.
    pub fn as_acp_takeover_reconciled(&self) -> Option<&AcpTakeoverReconciledData> {
        match &self.data {
            MessageData::AcpTakeoverReconciled(d) => Some(d),
            _ => None,
        }
    }

    /// Get the UniqueIndexConflictData if this is a UniqueIndexConflict message.
    pub fn as_unique_index_conflict(&self) -> Option<&UniqueIndexConflictData> {
        match &self.data {
            MessageData::UniqueIndexConflict(d) => Some(d),
            _ => None,
        }
    }

    /// Get the PendingDagQuarantinedData if this is a PendingDagQuarantined message.
    pub fn as_pending_dag_quarantined(&self) -> Option<&PendingDagQuarantinedData> {
        match &self.data {
            MessageData::PendingDagQuarantined(d) => Some(d),
            _ => None,
        }
    }

    /// Get the AcpOwedChangeRefusedData if this is an AcpOwedChangeRefused message.
    pub fn as_acp_owed_change_refused(&self) -> Option<&AcpOwedChangeRefusedData> {
        match &self.data {
            MessageData::AcpOwedChangeRefused(data) => Some(data),
            _ => None,
        }
    }

    /// Get the ActionExecution data if this is an ActionExecution message.
    pub fn as_action_execution(&self) -> Option<&ActionExecution> {
        match &self.data {
            MessageData::ActionExecution(data) => Some(data),
            _ => None,
        }
    }
}
