//! Per-peer selective CAR grant cache for outbound pushes.
//!
//! The cache closes the pre-send race. Post-ack/restart recovery does not rely
//! on its lifetime: the CAR serve path re-derives exact-root authority from the
//! durable replicator configuration, selected-transfer authority and DB-backed
//! root classification.

use std::hash::Hash;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::Duration;
use web_time::Instant;

use async_trait::async_trait;
use cid::Cid;
use defra_core::thread_bounds::MaybeSendSync;
use kovan::Atom;
use kovan_map::HopscotchMap;
use regolith::sync::OnceCell;

use crate::access::{
    BlockAcpMeta, BlockClass, BlockClassifier, DefaultBlockClassifier, LateBoundServeAcp,
};
use crate::transport::PeerId;

/// Covers the receiver's worst-case bounded DAG fetch retry budget (roughly
/// seven minutes with four providers) after it has acknowledged the PushLog.
const POST_ACK_RECOVERY_WINDOW: Duration = Duration::from_secs(10 * 60);
const MAX_SELECTIVE_CAR_GRANTS: usize = 65_536;
const MAX_SELECTIVE_CAR_GRANTS_PER_PEER: usize = 4096;

type PeerGrants = HopscotchMap<u64, Arc<PushGrant>, rapidhash::fast::RandomState>;

#[cfg_attr(not(target_arch = "wasm32"), async_trait)]
#[cfg_attr(target_arch = "wasm32", async_trait(?Send))]
trait SelectedCarStore: MaybeSendSync {
    async fn allows(&self, peer: &PeerId, root: &Cid) -> storage::corekv::Result<bool>;
}

#[cfg_attr(not(target_arch = "wasm32"), async_trait)]
#[cfg_attr(target_arch = "wasm32", async_trait(?Send))]
impl SelectedCarStore for storage::stores::Peerstore {
    async fn allows(&self, peer: &PeerId, root: &Cid) -> storage::corekv::Result<bool> {
        let peer = peer.as_str().to_owned();
        let root = root.to_bytes();
        self.run(move |store| async move { store.selected_car_root_allowed(&peer, &root).await })
            .await
    }
}

fn rapid_map<K, V>() -> HopscotchMap<K, V, rapidhash::fast::RandomState>
where
    K: Hash + Eq + Clone + 'static,
    V: Clone + 'static,
{
    HopscotchMap::with_hasher(rapidhash::fast::RandomState::default())
}

struct PushGrant {
    root_cid: Cid,
    /// Active pushes have no expiry. Dropping the registration starts the
    /// bounded post-ack recovery window instead of revoking access immediately.
    expires_at: Atom<Option<Instant>>,
}

impl PushGrant {
    fn is_live(&self, now: Instant) -> bool {
        self.expires_at
            .peek(|expiry| expiry.is_none_or(|expiry| expiry > now))
    }
}

pub(in crate::sync) struct SelectiveCarAccess {
    durable: OnceCell<Arc<dyn SelectedCarStore>>,
    next_id: AtomicU64,
    /// Replayed heads a receiver in Vera mode refused for being unsigned
    /// documents of a collection under a policy.
    replays_refused_unsigned: AtomicU64,
    /// Replayed or retried heads withheld because the peer may not read the
    /// protected document.
    replays_withheld: AtomicU64,
    recovery_window: Duration,
    /// A peer's map is never removed once created: removing it races with a
    /// grant registering into that same map. A departed peer leaves one empty
    /// map behind, bounded by the peers ever pushed to.
    grants: HopscotchMap<PeerId, Arc<PeerGrants>, rapidhash::fast::RandomState>,
}

impl Default for SelectiveCarAccess {
    fn default() -> Self {
        Self::with_recovery_window(POST_ACK_RECOVERY_WINDOW)
    }
}

impl SelectiveCarAccess {
    fn with_recovery_window(recovery_window: Duration) -> Self {
        Self {
            durable: OnceCell::new(),
            next_id: AtomicU64::new(0),
            replays_refused_unsigned: AtomicU64::new(0),
            replays_withheld: AtomicU64::new(0),
            recovery_window,
            grants: rapid_map(),
        }
    }

    /// Replayed heads counted by [`HeadHintCarAuthority::record_reply`].
    pub(super) fn replays_refused_unsigned(&self) -> u64 {
        self.replays_refused_unsigned.load(Ordering::Relaxed)
    }

    pub(super) fn replays_withheld(&self) -> u64 {
        self.replays_withheld.load(Ordering::Relaxed)
    }

    pub(super) fn register(
        self: &Arc<Self>,
        peer_id: PeerId,
        root_cid: Cid,
    ) -> Option<SelectiveCarAccessGuard> {
        let grant_id = self.next_id.fetch_add(1, Ordering::Relaxed);

        self.remove_expired(Instant::now());
        let peer_grants = match self.grants.get(&peer_id) {
            Some(peer_grants) => peer_grants,
            None => self
                .grants
                .get_or_insert(peer_id.clone(), Arc::new(rapid_map())),
        };
        peer_grants.insert(
            grant_id,
            Arc::new(PushGrant {
                root_cid,
                expires_at: Atom::new(None),
            }),
        );
        let mut peer_count = peer_grants.len();
        let mut total_grants = self.grant_count();
        if peer_count > MAX_SELECTIVE_CAR_GRANTS_PER_PEER || total_grants > MAX_SELECTIVE_CAR_GRANTS
        {
            self.reclaim_completed(&peer_grants);
            peer_count = peer_grants.len();
            total_grants = self.grant_count();
        }
        if peer_count > MAX_SELECTIVE_CAR_GRANTS_PER_PEER || total_grants > MAX_SELECTIVE_CAR_GRANTS
        {
            peer_grants.remove(&grant_id);
            tracing::warn!(
                peer_id = %peer_id,
                root_cid = %root_cid,
                peer_grants = peer_count - 1,
                total_grants = total_grants - 1,
                "Selective CAR authority capacity reached; retaining durable head marker"
            );
            return None;
        }

        Some(SelectiveCarAccessGuard {
            access: Arc::clone(self),
            peer_id,
            grant_id,
        })
    }

    fn grant_count(&self) -> usize {
        self.grants.values().map(|grants| grants.len()).sum()
    }

    fn reclaim_completed(&self, target_peer: &PeerGrants) {
        Self::reclaim_completed_while(target_peer, || {
            target_peer.len() > MAX_SELECTIVE_CAR_GRANTS_PER_PEER
        });
        for peer_grants in self.grants.values() {
            if self.grant_count() <= MAX_SELECTIVE_CAR_GRANTS {
                break;
            }
            Self::reclaim_completed_while(&peer_grants, || {
                self.grant_count() > MAX_SELECTIVE_CAR_GRANTS
            });
        }
    }

    fn reclaim_completed_while<F>(peer_grants: &PeerGrants, over_capacity: F)
    where
        F: ReclaimCompletedWhileCallback,
    {
        for (grant_id, grant) in peer_grants.iter() {
            if !over_capacity() {
                break;
            }
            // Expiry is published only when the registration's guard is dropped;
            // that completed entry cannot become an active send again.
            if grant.expires_at.peek(Option::is_some) {
                peer_grants.remove(&grant_id);
            }
        }
    }

    pub(super) fn allows_root(&self, peer_id: &PeerId, root_cid: &Cid) -> bool {
        let now = Instant::now();
        self.remove_expired(now);
        self.grants.get(peer_id).is_some_and(|peer_grants| {
            peer_grants
                .values()
                .any(|grant| grant.root_cid == *root_cid && grant.is_live(now))
        })
    }

    pub(super) async fn persisted_root_allowed(&self, peer: &PeerId, root: &Cid) -> bool {
        match self.durable.get() {
            Some(store) => match store.allows(peer, root).await {
                Ok(allowed) => allowed,
                Err(error) => {
                    tracing::debug!(%error, "Selected CAR authority unavailable; checking independent authority");
                    false
                }
            },
            None => false,
        }
    }

    fn finish_push(&self, peer_id: &PeerId, grant_id: u64) {
        let Some(grant) = self
            .grants
            .get(peer_id)
            .and_then(|peer_grants| peer_grants.get(&grant_id))
        else {
            return;
        };
        grant
            .expires_at
            .store(Some(Instant::now() + self.recovery_window));
        self.remove_expired(Instant::now());
    }

    fn remove_expired(&self, now: Instant) {
        for peer_grants in self.grants.values() {
            for (grant_id, grant) in peer_grants.iter() {
                if !grant.is_live(now) {
                    peer_grants.remove(&grant_id);
                }
            }
        }
    }
}

/// Cloneable capability used by replay/retry senders outside the coordinator.
/// Holding a grant proves that a head hint cannot be emitted before its rooted
/// selective-CAR authority is installed.
#[derive(Clone)]
pub struct HeadHintCarAuthority {
    access: Arc<SelectiveCarAccess>,
    serve_acp: Arc<LateBoundServeAcp>,
    classifier: Arc<dyn BlockClassifier>,
}

impl Default for HeadHintCarAuthority {
    fn default() -> Self {
        Self {
            // WASM readers are thread-local; keep the coordinator's shared API.
            #[cfg_attr(target_arch = "wasm32", allow(clippy::arc_with_non_send_sync))]
            access: Arc::new(SelectiveCarAccess::default()),
            serve_acp: Arc::new(LateBoundServeAcp::new()),
            classifier: Arc::new(DefaultBlockClassifier),
        }
    }
}

impl HeadHintCarAuthority {
    /// Bind the coordinator to its database's durable selected-transfer authority.
    /// The first binding owns this capability for its lifetime, including before
    /// the first send after reopening the node.
    #[cfg_attr(target_arch = "wasm32", allow(clippy::arc_with_non_send_sync))]
    pub fn bind_peerstore(&self, store: storage::stores::Peerstore) {
        self.access.durable.get_or_init_racy(|| Arc::new(store));
    }

    /// Count `reply` when it says the receiver, in Vera mode, refused the
    /// replayed head as an unsigned document of a collection under a
    /// policy: the replay senders' counterpart of the live push's
    /// `head_hints_refused_unsigned`.
    pub fn record_reply(&self, reply: &crate::message::PushLogReply) {
        if reply
            .err_message
            .as_deref()
            .is_some_and(crate::error::is_unsigned_refusal_message)
        {
            self.access
                .replays_refused_unsigned
                .fetch_add(1, Ordering::Relaxed);
        }
    }

    /// Replayed heads counted by [`Self::record_reply`].
    pub fn replays_refused_unsigned(&self) -> u64 {
        self.access.replays_refused_unsigned()
    }

    /// Replayed or retried heads withheld because the peer may not read the
    /// protected document.
    pub fn replays_withheld(&self) -> u64 {
        self.access.replays_withheld()
    }

    /// Count one replayed or retried head withheld by the read gate.
    pub fn record_withheld_replay(&self) {
        self.access.replays_withheld.fetch_add(1, Ordering::Relaxed);
    }

    /// Whether `peer_id` may read the protected document described by `meta`.
    /// A missing or unresolved peer identity is anonymous.
    pub async fn peer_may_read(&self, peer_id: &PeerId, meta: &BlockAcpMeta) -> bool {
        let Some(serve) = self.serve_acp.get() else {
            return true;
        };
        let identity = match serve.resolver.resolve(peer_id).await {
            Some(did) => acp::Identity::Authenticated(did),
            None => acp::Identity::Anonymous,
        };
        serve.gate.may_read(&identity, meta).await
    }

    /// Whether `peer_id` may receive the protected data block `(cid, block)`.
    /// Signature and definition blocks stay readable; a block the classifier
    /// cannot attribute fails closed.
    pub async fn peer_may_read_block(&self, peer_id: &PeerId, cid: &Cid, block: &[u8]) -> bool {
        if self.serve_acp.get().is_none() {
            return true;
        }
        let meta = match self.classifier.classify(cid, block).await {
            BlockClass::Allow => return true,
            BlockClass::Data(meta) if meta.policy.is_some() => meta,
            BlockClass::Data(_) => return true,
            BlockClass::Deny => return false,
        };
        self.peer_may_read(peer_id, &meta).await
    }

    #[cfg(test)]
    pub(super) fn new(access: Arc<SelectiveCarAccess>) -> Self {
        Self {
            access,
            serve_acp: Arc::new(LateBoundServeAcp::new()),
            classifier: Arc::new(DefaultBlockClassifier),
        }
    }

    /// Build an authority bound to the node's ACP read gate and block
    /// classifier so push paths apply the same per-block decision as CAR.
    pub fn with_read_gate(
        serve_acp: Arc<LateBoundServeAcp>,
        classifier: Arc<dyn BlockClassifier>,
    ) -> Self {
        Self {
            access: Arc::new(SelectiveCarAccess::default()),
            serve_acp,
            classifier,
        }
    }

    pub(super) fn with_parts(
        access: Arc<SelectiveCarAccess>,
        serve_acp: Arc<LateBoundServeAcp>,
        classifier: Arc<dyn BlockClassifier>,
    ) -> Self {
        Self {
            access,
            serve_acp,
            classifier,
        }
    }

    pub fn register(&self, peer_id: PeerId, root_cid: Cid) -> Option<HeadHintCarGrant> {
        self.access
            .register(peer_id, root_cid)
            .map(HeadHintCarGrant)
    }
}

#[must_use = "the CAR grant must cover the corresponding PushLog attempt"]
pub struct HeadHintCarGrant(#[allow(dead_code)] SelectiveCarAccessGuard);

pub(super) struct SelectiveCarAccessGuard {
    access: Arc<SelectiveCarAccess>,
    peer_id: PeerId,
    grant_id: u64,
}

impl Drop for SelectiveCarAccessGuard {
    fn drop(&mut self) {
        self.access.finish_push(&self.peer_id, self.grant_id);
    }
}

trait ReclaimCompletedWhileCallback: Fn() -> bool {}

impl<CallbackImplementation> ReclaimCompletedWhileCallback for CallbackImplementation where
    CallbackImplementation: Fn() -> bool + ?Sized
{
}

#[cfg(test)]
mod tests;
