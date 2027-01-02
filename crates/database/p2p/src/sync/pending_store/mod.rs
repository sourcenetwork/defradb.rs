//! Durable pending-DAG registrations (#1099), and the node's view of them.
//!
//! A hub success-acks a PushLog whose DAG has missing links on the strength of
//! its pending-DAG registration; the pusher then deletes its persisted retry
//! record. If the registration lived only in process memory, a crash between
//! the ack and block-sync completion would silently lose the document (modeled in
//! `proofs/tla/PendingDagRestart.tla`). Each push-originated registration is
//! therefore durable: written before the success reply, deleted only when the
//! root is merged or quarantined (#1128, a deterministic content rejection
//! that will never succeed on replay; never at DagReady emission, TTL
//! eviction, or clear), and re-driven at startup and by the periodic resync
//! sweep.
//!
//! Every transition is one engine transaction of the [`PendingDagStorage`]:
//! registering a root, with the retirement of the parent it supersedes as its
//! sender scope's current head, a slot under the durable cap (`slots`) and a
//! charge to its announcing peer's share (`shares`); discharging it after a merge;
//! quarantining it; and the sweep that reads every record. Concurrent
//! transitions that touch the same keys settle in the engine, so no lock
//! orders them. Each one updates the [`PersistedView`], the in-memory view of
//! what is durable, from its commit, in commit-receipt order: the view sees
//! the transitions of one root in the order they committed.
//!
//! Pull-originated registrations (DocSync/BranchableSync) are not persisted:
//! no remote retry state is destroyed by their acks, so restart loss is
//! recoverable by re-issuing the pull.

mod bytes;
mod meta;
mod pooled;
mod shares;
mod slots;
mod store;
#[cfg(test)]
mod tests;
mod view;

use async_trait::async_trait;
use cid::Cid;
use defra_core::thread_bounds::MaybeSendSync;
use serde::{Deserialize, Serialize};
use std::sync::Arc;
use web_time::{SystemTime, UNIX_EPOCH};

use crate::error::{Error, Result};
use crate::ExplicitReplayAuthorization;

pub use pooled::pooled_pending_store;
#[cfg(test)]
pub(crate) use store::footprint as record_footprint;
pub use store::PendingDagStore;
#[cfg(test)]
pub(crate) use store::{encode_evidence, MAX_QUARANTINED_BYTES, MAX_QUARANTINED_DAGS};
pub use view::PersistedView;

/// Maximum number of same-root announcers retained in addition to the
/// immutable origin provider. Each unavailable provider consumes a bounded
/// selective-CAR attempt, so this durable list must remain bounded too.
pub(crate) const MAX_PENDING_DAG_ALTERNATE_PROVIDERS: usize = 3;

/// Verified explicit-replay authorization carried by a persisted registration.
/// The original proof is retained so a restored replay can authenticate a
/// reverse KMS request without trusting the request's claimed DID.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PersistedReplayAuthorization {
    pub source_peer_id: String,
    pub target_peer_id: String,
    pub collection_id: String,
    pub authorizer_did: String,
    pub expires_at: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub capability: Option<String>,
}

impl From<&ExplicitReplayAuthorization> for PersistedReplayAuthorization {
    fn from(auth: &ExplicitReplayAuthorization) -> Self {
        Self {
            source_peer_id: auth.source_peer_id.clone(),
            target_peer_id: auth.target_peer_id.clone(),
            collection_id: auth.collection_id.clone(),
            authorizer_did: auth.authorizer_did.clone(),
            expires_at: auth.expires_at,
            capability: auth.capability.clone(),
        }
    }
}

impl From<PersistedReplayAuthorization> for ExplicitReplayAuthorization {
    fn from(auth: PersistedReplayAuthorization) -> Self {
        Self {
            source_peer_id: auth.source_peer_id,
            target_peer_id: auth.target_peer_id,
            collection_id: auth.collection_id,
            authorizer_did: auth.authorizer_did,
            expires_at: auth.expires_at,
            capability: auth.capability,
        }
    }
}

/// Compact durable form of one pending-DAG registration.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PersistedPendingDag {
    pub doc_id: String,
    pub collection_id: String,
    #[serde(default)]
    pub head_priority: Option<u64>,
    pub creator: String,
    pub source_peer: Option<String>,
    /// Additional authenticated peers that announced this exact root.
    /// The original source remains immutable; alternates only extend the
    /// recovery rotation and therefore cannot hijack ownership.
    #[serde(default)]
    pub alternate_providers: Vec<String>,
    pub is_explicit_replicator: bool,
    pub explicit_replay_authorization: Option<PersistedReplayAuthorization>,
}

impl PersistedPendingDag {
    pub fn to_bytes(&self) -> Result<Vec<u8>> {
        defra_core::cbor::to_vec(self).map_err(|e| Error::Storage(e.to_string()))
    }

    pub fn from_bytes(bytes: &[u8]) -> Result<Self> {
        defra_core::cbor::from_slice(bytes).map_err(|e| Error::Storage(e.to_string()))
    }
}

/// A pending-DAG record whose merge failed deterministically (e.g. a unique-index
/// rejection): moved out of the live keyspace, retained for forensics and counted,
/// and never re-driven by the resync sweep.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PersistedQuarantinedDag {
    pub record: PersistedPendingDag,
    pub reason: String,
    pub quarantined_at_unix_secs: u64,
    /// The slot this root still owns while quarantined, so capacity is returned
    /// only when the last record for the root goes.
    #[serde(default)]
    pub slot: Option<u64>,
}

impl PersistedQuarantinedDag {
    pub fn to_bytes(&self) -> Result<Vec<u8>> {
        defra_core::cbor::to_vec(self).map_err(|e| Error::Storage(e.to_string()))
    }

    pub fn from_bytes(bytes: &[u8]) -> Result<Self> {
        defra_core::cbor::from_slice(bytes).map_err(|e| Error::Storage(e.to_string()))
    }

    /// Current wall-clock time as Unix seconds, for stamping `quarantined_at_unix_secs`.
    pub fn now_unix_secs() -> u64 {
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or(0)
    }
}

/// A registration to make durable.
#[derive(Debug, Clone, Copy)]
pub struct Registration<'a> {
    pub root: Cid,
    /// The heads `root` links as parents: it retires its scope's durable
    /// current head only when that head is one of them.
    pub parents: &'a [Cid],
    pub record: &'a PersistedPendingDag,
    /// Durable registrations allowed at once: the number of slots. `None`
    /// takes no new slot or share: ordinary gossip deferrals are bounded by
    /// bytes, but a root with retained evidence must reuse a paid admission.
    pub capacity: Option<usize>,
    /// Durable registrations one announcing peer may hold at once: its share.
    pub peer_capacity: usize,
}

/// How a registration ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Admission {
    /// The root holds a record: a new one, one that took over the slot of the
    /// parent it retired as its sender scope's current head, or its own
    /// rewritten.
    Registered {
        /// The parent this root retired as its sender scope's current head.
        retired: Option<Cid>,
    },
    /// No slot or global byte capacity is available: nothing was written.
    AtCapacity,
    /// The source would exceed its slot or byte share: nothing was written.
    AtPeerCapacity,
}

/// The durable registrations. Each method that changes them is one engine
/// transaction, and tells `view` what it changed, in commit-receipt order,
/// once it commits.
#[cfg_attr(not(target_arch = "wasm32"), async_trait)]
#[cfg_attr(target_arch = "wasm32", async_trait(?Send))]
pub trait PendingDagStorage: MaybeSendSync {
    /// Registers a root: its record, the retirement of its sender scope's
    /// durable current head when the root links it as a parent, and, for a
    /// root new to the store that retires none, a free slot under the
    /// capacity and a charge to its peer's share.
    /// Every registration, rewrites and slotless gossip included, must fit
    /// both durable byte allowances after crediting any retired rows.
    async fn register(
        &self,
        registration: Registration<'_>,
        view: &Arc<PersistedView>,
    ) -> Result<Admission>;

    /// Deletes a root's record, frees its slot and gives its charge back.
    /// Returns whether it had a record.
    async fn remove(&self, root_cid: &Cid, view: &Arc<PersistedView>) -> Result<bool>;

    /// Moves a terminally rejected root to the quarantine keyspace: its
    /// quarantine record, which keeps the root's slot and charge, and the
    /// deletion of its live record. Returns whether it was quarantined before.
    async fn quarantine(
        &self,
        root_cid: &Cid,
        entry: &PersistedQuarantinedDag,
        view: &Arc<PersistedView>,
    ) -> Result<bool>;

    /// Every live record, read by a transaction that `view` is rebuilt from:
    /// a record that comes or goes while the sweep runs makes it run again.
    async fn sweep(&self, view: &Arc<PersistedView>) -> Result<Vec<(Cid, PersistedPendingDag)>>;

    /// Writes a record as it is, holding no slot and telling no view: for
    /// seeding a store, never for registering a root.
    async fn put(&self, root_cid: &Cid, record: &PersistedPendingDag) -> Result<()>;

    /// Every live record, as of one snapshot.
    async fn load_all(&self) -> Result<Vec<(Cid, PersistedPendingDag)>>;

    async fn is_quarantined(&self, root_cid: &Cid) -> Result<bool>;

    /// The root's live record as it is now, when it is one to re-drive: still
    /// held, not merged or evicted away since an earlier read, and not a
    /// leftover of the root's rejection that a sweep retires. `None`
    /// otherwise. Decide from one snapshot: an admitted re-push can coexist
    /// with evidence of the earlier rejection.
    async fn restorable(&self, root_cid: &Cid) -> Result<Option<PersistedPendingDag>>;

    /// Records `head_priority` on the root's live record, written before
    /// records carried one, applied to the record as it is now and never
    /// writing one back. Returns whether the record is still the root's to
    /// restore: `false` once it is gone or is a leftover of the root's
    /// rejection. A store that keeps no priorities restores it as it is.
    async fn upgrade_head_priority(
        &self,
        root_cid: &Cid,
        _head_priority: u64,
        _view: &Arc<PersistedView>,
    ) -> Result<bool> {
        Ok(self.restorable(root_cid).await?.is_some())
    }

    /// Drops quarantine records older than the retention period, and the
    /// oldest beyond either bound, returning the capacity their roots held.
    /// Returns how many were dropped.
    async fn expire_quarantined(
        &self,
        now_unix_secs: u64,
        view: &Arc<PersistedView>,
    ) -> Result<usize>;
    /// How many quarantine records the store retains, readable or not: the
    /// gauge starts from it, as every drop counts each record it deletes.
    async fn quarantined_count(&self) -> Result<usize>;
    async fn load_quarantined(&self) -> Result<Vec<(Cid, PersistedQuarantinedDag)>>;
    async fn remove_quarantined(&self, root_cid: &Cid, view: &Arc<PersistedView>) -> Result<()>;
}
