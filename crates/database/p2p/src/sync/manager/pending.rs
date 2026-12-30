//! Pending DAG tracking for block synchronization.

use rapidhash::{RapidHashMap, RapidHashSet};
use std::ops::Deref;
use std::sync::Arc;
use std::time::Duration;
use web_time::Instant;

use cid::Cid;
use kovan::Atom;

use crate::sync::head_scope::{HeadVersion, Scope, ScopeDecision};
use crate::ExplicitReplayAuthorization;

/// Default time-to-live for a pending DAG entry that was never acknowledged
/// (`SyncConfig::pending_dag_ttl`).
///
/// Such entries older than this are evicted during insertion to prevent
/// indefinitely stale DAGs from accumulating.
pub const PENDING_DAG_TTL: Duration = Duration::from_secs(300);

/// Who put an entry in the pending map, which decides how it leaves.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PendingOrigin {
    /// A sender's PushLog registered it. Once acknowledged it is the head's
    /// one owner, so it leaves only on merge, quarantine or a head of its
    /// scope that links it.
    Push,
    /// The resync sweep re-registered it from its durable record (a push
    /// acknowledged before a restart). It leaves as a `Push` entry does.
    Restored,
    /// A local pull-sync merge yielded its work budget. No sender waits on it
    /// and it has no durable record, so it lives only while its merge keeps
    /// yielding: the first turn that ends any other way removes it.
    LocalContinuation,
    /// A root parked behind a local storage owner before any PushLog registered
    /// it. Nothing is persisted and no sender is covered: it expires under the
    /// TTL, and a PushLog for its root registers that root itself.
    Parked,
}

impl PendingOrigin {
    /// Whether a sender's PushLog is covered by this entry.
    pub fn covers_sender(self) -> bool {
        matches!(self, Self::Push | Self::Restored)
    }
}

/// Metadata for a pending DAG sync waiting for block sync to complete.
#[derive(Debug, Clone)]
pub struct PendingDag {
    /// Document ID from the original PushLog message
    pub doc_id: String,
    /// Collection ID from the original PushLog message
    pub collection_id: String,
    /// Monotonic priority decoded from the announced composite/collection
    /// head. `None` disables scope retirement because subsumption is unknown.
    pub head_priority: Option<u64>,
    /// Creator from the original PushLog message
    pub creator: String,
    /// CIDs still missing (gets smaller as blocks arrive via block sync)
    #[allow(dead_code)] // Used for tracking block-sync progress
    pub missing: RapidHashSet<Cid>,
    /// Whether the window may omit a dependency, because a link did not fit
    /// or a read could not establish the complete frontier. The window's
    /// length alone cannot distinguish those cases from a complete frontier.
    pub omitted_links: bool,
    /// The peer that originally provided this DAG (e.g. DocSync reply sender).
    /// Always included in the block-sync provider list during retries so the
    /// blocks can be fetched even if the peer isn't in connected_peers().
    pub source_peer: Option<String>,
    /// Authenticated same-root announcers retained as recovery alternates.
    /// These never replace `source_peer` or reset the receiver retry clock.
    pub alternate_providers: Vec<String>,
    /// True when the DAG originated from an explicit replicator push.
    pub is_explicit_replicator: bool,
    /// Capability-based explicit replay authorization carried by two-stream pushes.
    pub explicit_replay_authorization: Option<ExplicitReplayAuthorization>,
    /// Whether a success reply can rely on this entry for eventual recovery.
    pub is_recovery_registered: bool,
    /// When this entry was inserted (for TTL eviction).
    pub inserted_at: Instant,
    /// How many times `retry_pending_dag` has been invoked for this root.
    ///
    /// Surfaced in diagnostic logs so the single aggregated WARN on terminal
    /// failure can carry an attempt count without scraping intermediate noise.
    pub attempts: u32,
    /// Number of block-sync/CAR fetch rounds that exhausted providers without
    /// yielding a complete DAG for this root.
    pub fetch_failures: u32,
    /// Most recent provider-exhaustion error for this root, if any.
    pub last_fetch_error: Option<String>,
    /// Earliest instant a fetch dispatch may be claimed for this root.
    /// Every dispatch site must win `try_claim_pending_dag_dispatch`,
    /// which advances this by `retry_backoff(dispatches)`, the receiver's
    /// re-arm pacing (#1112 inbound half, #1116 stage 2).
    pub next_retry_at: crate::rt::time::Instant,
    /// A key arrived since the last claim, so its retry must survive re-arming.
    pub key_arrival_pending: bool,
    /// Fetch dispatches claimed for this root (drives the backoff rung).
    pub dispatches: u32,
    /// Clock-dispatched fetch attempts that ended with this root's DAG still
    /// incomplete; every `MAX_FETCH_ATTEMPTS`-th is reported as exhaustion.
    pub incomplete_attempts: u32,
    /// Committed merge work yielded with a locally ready DAG. Never persisted:
    /// restart/TTL recovery must validate local availability again.
    pub merge_continuation: bool,
    /// Transient local contention; discarded with this bounded pending root.
    pub storage_blocker: Option<Cid>,
    /// Who put this entry in the map.
    pub origin: PendingOrigin,
    /// How this root's attempts have gone; exported, read by nothing else.
    pub estimates: crate::sync::arbitration::RootEstimates,
}

impl PendingDag {
    /// Another document in the same collection can share a field. Even a
    /// complete window can be stale if a parent arrived during publication.
    pub(super) fn needs_probe(&self, collection_id: &str) -> bool {
        self.collection_id == collection_id && (self.omitted_links || !self.missing.is_empty())
    }

    /// Whether the per-root retry clock dispatches this entry: a registration,
    /// or a parked placeholder whose blocker has to be checked before it is due.
    pub fn is_clock_dispatched(&self) -> bool {
        self.is_recovery_registered || self.origin == PendingOrigin::Parked
    }

    /// An entry expires only while it is not acknowledged. Once the sender has
    /// a success reply it has dropped its retry marker, so this entry is the
    /// head's one owner: it stays until merge, quarantine or a head of its
    /// scope that links it, bounded by `max_pending_dags`. A local continuation does not
    /// expire either; it ends when its merge stops yielding, and a parked root
    /// expires until a PushLog registers it (`PendingOrigin`).
    pub fn is_expired(&self, now: Instant, ttl: Duration) -> bool {
        !self.is_recovery_registered && now.duration_since(self.inserted_at) >= ttl
    }
}

/// Pending roots and the reverse index used to route arriving blocks only to
/// roots that are waiting for them.
///
/// Values sit behind `Arc` so a copy of the registry shares every untouched
/// entry and a write pays for the entries it changes.
#[derive(Debug, Default, Clone)]
pub(super) struct PendingDagRegistry {
    roots: RapidHashMap<Cid, Arc<PendingDag>>,
    /// How many of one root's absent links are resident at once. Zero is treated as one.
    frontier_limit: usize,
    waiters: RapidHashMap<Cid, Arc<RapidHashSet<Cid>>>,
    roots_by_source: RapidHashMap<Arc<str>, usize>,
    current_by_source_scope: RapidHashMap<Arc<Scope>, HeadVersion>,
}

impl Deref for PendingDagRegistry {
    type Target = RapidHashMap<Cid, Arc<PendingDag>>;

    fn deref(&self) -> &Self::Target {
        &self.roots
    }
}

impl PendingDagRegistry {
    /// The current head of `scope` among the pending roots.
    fn current(&self, scope: &Scope) -> Option<HeadVersion> {
        self.current_by_source_scope.get(scope).copied()
    }

    /// Whether the scope of this head has a current head among the pending roots.
    pub(super) fn has_scope_head(
        &self,
        root_cid: Cid,
        source_peer: Option<&str>,
        collection_id: &str,
        doc_id: &str,
        head_priority: Option<u64>,
    ) -> bool {
        Scope::of(root_cid, source_peer, collection_id, doc_id, head_priority)
            .is_some_and(|(scope, _)| self.current(&scope).is_some())
    }

    pub(super) fn scope_head_is_refresh_or_newer(
        &self,
        root_cid: Cid,
        parents: &[Cid],
        source_peer: Option<&str>,
        collection_id: &str,
        doc_id: &str,
        head_priority: Option<u64>,
    ) -> bool {
        Scope::of(root_cid, source_peer, collection_id, doc_id, head_priority).is_some_and(
            |(scope, version)| {
                ScopeDecision::refreshes_or_supersedes(version, parents, self.current(&scope))
            },
        )
    }

    fn scope_of(root_cid: Cid, dag: &PendingDag) -> Option<(Scope, HeadVersion)> {
        Scope::of(
            root_cid,
            dag.source_peer.as_deref(),
            &dag.collection_id,
            &dag.doc_id,
            dag.head_priority,
        )
    }

    pub(super) fn scope_head_decision(
        &self,
        root_cid: Cid,
        parents: &[Cid],
        dag: &PendingDag,
    ) -> ScopeDecision {
        match Self::scope_of(root_cid, dag) {
            None => ScopeDecision::Independent,
            Some((scope, version)) => ScopeDecision::of(version, parents, self.current(&scope)),
        }
    }

    /// Whether any entry has expired at `now` under `ttl`.
    pub(super) fn has_expired(&self, now: Instant, ttl: Duration) -> bool {
        self.roots.values().any(|dag| dag.is_expired(now, ttl))
    }

    pub(super) fn snapshot(&self, root_cid: &Cid) -> Option<PendingDag> {
        self.roots.get(root_cid).map(|dag| PendingDag::clone(dag))
    }

    pub(super) fn get_mut(&mut self, root_cid: &Cid) -> Option<&mut PendingDag> {
        self.roots.get_mut(root_cid).map(Arc::make_mut)
    }

    pub(super) fn insert(&mut self, root_cid: Cid, mut dag: PendingDag) -> Option<PendingDag> {
        // Only a window of the walk is ever resident: the rest of a wide DAG is
        // refilled from the blocks that arrive. Sorting first makes the window a
        // deterministic prefix rather than whichever links hashed first.
        let limit = self.frontier_limit.max(1);
        if dag.missing.len() > limit {
            let mut window: Vec<Cid> = dag.missing.iter().copied().collect();
            window.sort();
            window.truncate(limit);
            dag.missing = window.into_iter().collect();
            dag.omitted_links = true;
        }
        let previous = self.remove(&root_cid);
        for missing_cid in &dag.missing {
            Arc::make_mut(self.waiters.entry(*missing_cid).or_default()).insert(root_cid);
        }
        if let Some(source_peer) = &dag.source_peer {
            match self.roots_by_source.get_mut(source_peer.as_str()) {
                Some(count) => *count += 1,
                None => {
                    self.roots_by_source
                        .insert(Arc::from(source_peer.as_str()), 1);
                }
            }
        }
        if let Some((scope, version)) = Self::scope_of(root_cid, &dag) {
            if self
                .current(&scope)
                .is_none_or(|current| version >= current)
            {
                self.current_by_source_scope
                    .insert(Arc::new(scope), version);
            }
        }
        self.roots.insert(root_cid, Arc::new(dag));
        previous
    }

    pub(super) fn remove(&mut self, root_cid: &Cid) -> Option<PendingDag> {
        let dag = self.roots.remove(root_cid)?;
        for missing_cid in &dag.missing {
            self.remove_waiter(missing_cid, root_cid);
        }
        if let Some(source_peer) = &dag.source_peer {
            let remove_source = self
                .roots_by_source
                .get_mut(source_peer.as_str())
                .is_some_and(|count| {
                    debug_assert!(*count > 0);
                    *count = count.saturating_sub(1);
                    *count == 0
                });
            if remove_source {
                self.roots_by_source.remove(source_peer.as_str());
            }
        }
        if let Some((scope, _)) = Self::scope_of(*root_cid, &dag) {
            if self
                .current(&scope)
                .is_some_and(|current| current.cid == *root_cid)
            {
                self.current_by_source_scope.remove(&scope);
            }
        }
        Some(Arc::try_unwrap(dag).unwrap_or_else(|shared| PendingDag::clone(&shared)))
    }

    /// Entries held per source peer.
    pub(super) fn held_by_source(&self) -> RapidHashMap<Arc<str>, usize> {
        self.roots_by_source.clone()
    }

    pub(super) fn source_count(&self, source_peer: &str) -> usize {
        self.roots_by_source
            .get(source_peer)
            .copied()
            .unwrap_or_default()
    }

    /// Replace `root_cid`'s frontier, keeping at most `limit` links: the rest
    /// stay unindexed, and the arriving blocks refill this window as they are
    /// walked, so a wide DAG makes progress a window at a time.
    /// [`replace_missing`](Self::replace_missing) with the omission decided by
    /// the caller, for a frontier a failed walk produced.
    pub(super) fn replace_missing_omitting(
        &mut self,
        root_cid: &Cid,
        missing: RapidHashSet<Cid>,
        omitted: bool,
    ) -> bool {
        let replaced = self.replace_missing(root_cid, missing);
        if replaced && omitted {
            if let Some(dag) = self.roots.get_mut(root_cid) {
                Arc::make_mut(dag).omitted_links = true;
            }
        }
        replaced
    }

    pub(super) fn replace_missing(&mut self, root_cid: &Cid, missing: RapidHashSet<Cid>) -> bool {
        let limit = self.frontier_limit.max(1);
        let Some(previous) = self.roots.get(root_cid).map(|dag| dag.missing.clone()) else {
            return false;
        };

        // The window is a prefix of the walk: the remaining links are not
        // indexed yet, and a later refill brings them into view. The omission is
        // decided from the walk as a whole and published with the window, so the
        // truncated call below cannot clear what this one recorded.
        let omitted = missing.len() > limit;
        let missing = if omitted {
            let mut window: Vec<Cid> = missing.iter().copied().collect();
            window.sort();
            window.truncate(limit);
            window.into_iter().collect()
        } else {
            missing
        };
        for missing_cid in previous.difference(&missing) {
            self.remove_waiter(missing_cid, root_cid);
        }
        for missing_cid in missing.difference(&previous) {
            Arc::make_mut(self.waiters.entry(*missing_cid).or_default()).insert(*root_cid);
        }
        if let Some(dag) = self.roots.get_mut(root_cid) {
            let dag = Arc::make_mut(dag);
            dag.omitted_links = omitted;
            dag.missing = missing;
        }
        true
    }

    pub(super) fn waiting_roots(&self, missing_cid: &Cid) -> Vec<Cid> {
        self.waiters
            .get(missing_cid)
            .map(|roots| roots.iter().copied().collect())
            .unwrap_or_default()
    }

    pub(super) fn has_waiters(&self, missing_cid: &Cid) -> bool {
        self.waiters.contains_key(missing_cid)
    }

    /// Advancing a root's frontier on an arrival. `inconclusive` is set when
    /// the arrival's links could not be established — a failed read, or a child
    /// whose subtree is not known complete — because then the root must stay
    /// eligible for a dependency this advance cannot name.
    pub(super) fn advance_waiters(
        &mut self,
        received_cid: &Cid,
        newly_missing: &[Cid],
        inconclusive: bool,
    ) -> Vec<Cid> {
        let frontier_limit = self.frontier_limit.max(1);
        let waiting_roots: Vec<Cid> = self
            .waiters
            .remove(received_cid)
            .map(|roots| roots.iter().copied().collect())
            .unwrap_or_default();
        let mut emptied = Vec::new();

        for root_cid in waiting_roots {
            let Some(dag) = self.roots.get_mut(&root_cid).map(Arc::make_mut) else {
                continue;
            };
            if !dag.missing.remove(received_cid) {
                continue;
            }
            // An arrival whose contents could not be read (or whose subtree is
            // not known to be complete) says nothing about what it links: the
            // root must stay eligible for a dependency this advance cannot name.
            if inconclusive {
                dag.omitted_links = true;
            }

            // Keep the remaining resident links and add newly found links
            // in discovery order until the window fills.
            for missing_cid in newly_missing {
                if dag.missing.len() >= frontier_limit && !dag.missing.contains(missing_cid) {
                    // A skipped link is an omission: this root may wait on a
                    // CID the window does not name.
                    dag.omitted_links = true;
                    break;
                }
                if dag.missing.insert(*missing_cid) {
                    Arc::make_mut(self.waiters.entry(*missing_cid).or_default()).insert(root_cid);
                }
            }
            if dag.missing.is_empty() {
                emptied.push(root_cid);
            }
        }

        emptied
    }

    fn remove_waiter(&mut self, missing_cid: &Cid, root_cid: &Cid) {
        let remove_entry = self.waiters.get_mut(missing_cid).is_some_and(|roots| {
            let roots = Arc::make_mut(roots);
            roots.remove(root_cid);
            roots.is_empty()
        });
        if remove_entry {
            self.waiters.remove(missing_cid);
        }
    }
}

/// The registry shared by every sync path, replaced as one unit on each
/// write: admission reads the capacity, the per-source quota and the scope
/// head before inserting, and an insert or removal touches all four indexes.
#[derive(Debug, Default)]
pub(super) struct SharedPendingDags(Atom<PendingDagRegistry>);

impl SharedPendingDags {
    /// A registry whose roots each keep at most `frontier_limit` absent links
    /// resident.
    pub(super) fn with_frontier_limit(frontier_limit: usize) -> Self {
        Self(regolith::sync::Atom::new(PendingDagRegistry {
            frontier_limit: frontier_limit.max(1),
            ..PendingDagRegistry::default()
        }))
    }

    pub(super) fn read<R>(&self, f: impl ReadCallback<R>) -> R {
        self.0.peek(f)
    }

    /// Apply `f` to a copy of the registry and publish it. `f` may run more
    /// than once under contention, so it must stay pure.
    pub(super) fn update<R>(&self, mut f: impl UpdateCallback<R>) -> R {
        loop {
            let current = self.0.load();
            let mut next = PendingDagRegistry::clone(&current);
            let result = f(&mut next);
            if self.0.compare_and_swap(&current, next).is_ok() {
                return result;
            }
        }
    }
}

/// Clock dispatches after which a root with a durable record gives its
/// in-memory entry to a durable root waiting for one, keeping its record
/// (`PendingDagLease::finish_attempt`): the attempts a reply-driven fetch
/// makes before it gives up.
pub const PENDING_ROTATE_AFTER_DISPATCHES: u32 = 3;

/// Base delay before the first scheduled re-dispatch of a pending root.
pub const PENDING_RETRY_BASE: Duration = Duration::from_secs(2);
/// Local committed work is immediately eligible; the bounded scheduler owns fairness.
pub const PENDING_MERGE_CONTINUATION_DELAY: Duration = Duration::ZERO;
/// Ceiling for the per-root dispatch backoff.
pub const PENDING_RETRY_CAP: Duration = Duration::from_secs(60);

/// Seconds from the first fetch dispatch of a pending root to the fifth, when
/// every dispatch in between fails to complete the DAG.
///
/// A pushed block whose DAG is incomplete is acked as success once it is
/// registered pending, so the sender stops retrying and the receiver owns
/// recovery on this ladder alone. Anything that waits on convergence has to
/// allow at least this long, or it reports a fault where the pacing is simply
/// still running; `a_root_that_keeps_failing_is_not_retried_for_a_minute`
/// pins the arithmetic.
pub const PENDING_RECOVERY_WORST_CASE_SECS: u64 = 60;

/// Capped exponential backoff for pending-DAG fetch dispatches: 2s, 4s,
/// 8s, 16s, 32s, then 60s forever.
pub fn retry_backoff(dispatches: u32) -> Duration {
    let shifted = PENDING_RETRY_BASE.saturating_mul(1u32 << dispatches.min(5));
    shifted.min(PENDING_RETRY_CAP)
}

pub(super) trait ReadCallback<R>: FnOnce(&PendingDagRegistry) -> R {}

impl<CallbackImplementation, R> ReadCallback<R> for CallbackImplementation where
    CallbackImplementation: FnOnce(&PendingDagRegistry) -> R + ?Sized
{
}

pub(super) trait UpdateCallback<R>: FnMut(&mut PendingDagRegistry) -> R {}

impl<CallbackImplementation, R> UpdateCallback<R> for CallbackImplementation where
    CallbackImplementation: FnMut(&mut PendingDagRegistry) -> R + ?Sized
{
}
