//! What this node holds durably, as the commits that changed it say.
//!
//! The view keeps the roots with a durable record, how many of them and how
//! many bytes each announcing peer holds and, for each sender scope, its
//! durable current head. Byte admission itself uses the transaction's
//! validated counters, not this asynchronously published snapshot.
//! Nothing writes it but a commit of the store:
//! each transition registers one of the callbacks below on its transaction,
//! and the store dispatches them in commit-receipt order. Two transitions of
//! one root therefore land in the order they committed, and a sweep, which
//! rebuilds the view from the records it read, lands between the commits
//! before it and those after it.

use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::Arc;

use cid::Cid;
use kovan_map::HopscotchMap;
use rapidhash::fast::RandomState;
use rapidhash::RapidHashSet;
use storage::corekv::TxnCallback;

use super::shares::{self, Charge};
use super::PersistedPendingDag;
use crate::sync::head_scope::{HeadVersion, Scope, ScopeDecision};
use crate::sync::manager::{
    DEFAULT_GOSSIP_DEFERRAL_PEER_BYTES, DEFAULT_GOSSIP_DEFERRAL_TOTAL_BYTES,
};

/// The roots with a durable record, the peer that announced each, the
/// durable current head of each sender scope, and the bytes the records take
/// per source peer and in all.
pub struct PersistedView {
    roots: HopscotchMap<Cid, Footprint, RandomState>,
    /// The live records charged to each payer. Only the commits'
    /// callbacks change it, and the store runs those one at a time.
    sources: HopscotchMap<Option<String>, usize, RandomState>,
    source_bytes: HopscotchMap<String, u64, RandomState>,
    total_bytes: AtomicU64,
    pub(super) peer_limit: u64,
    pub(super) total_limit: u64,
    scope_heads: HopscotchMap<Scope, HeadVersion, RandomState>,
    quarantined: AtomicUsize,
}

/// Recovery uses the provider; slot admission uses the payer.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Footprint {
    source: Option<String>,
    charge: Charge,
}

impl Footprint {
    fn payer(&self) -> Option<&Option<String>> {
        match &self.charge {
            Charge::Source => Some(&self.source),
            Charge::Other(peer) => Some(peer),
            Charge::Uncharged => None,
        }
    }

    fn of(record: &PersistedPendingDag, charge: Charge) -> Self {
        Self {
            charge,
            source: record.source_peer.clone(),
        }
    }
}

impl Default for PersistedView {
    fn default() -> Self {
        Self::with_byte_limits(
            DEFAULT_GOSSIP_DEFERRAL_PEER_BYTES,
            DEFAULT_GOSSIP_DEFERRAL_TOTAL_BYTES,
        )
    }
}

impl PersistedView {
    pub(crate) fn with_byte_limits(peer_limit: u64, total_limit: u64) -> Self {
        Self {
            peer_limit,
            total_limit,
            roots: HopscotchMap::with_hasher(RandomState::default()),
            sources: HopscotchMap::with_hasher(RandomState::default()),
            source_bytes: HopscotchMap::with_hasher(RandomState::default()),
            total_bytes: AtomicU64::new(0),
            scope_heads: HopscotchMap::with_hasher(RandomState::default()),
            quarantined: AtomicUsize::new(0),
        }
    }

    /// Whether a root has a durable record.
    pub fn contains(&self, root: &Cid) -> bool {
        self.roots.contains_key(root)
    }

    /// How many roots have a durable record.
    pub fn len(&self) -> usize {
        self.roots.len()
    }

    /// Whether no root has a durable record.
    pub fn is_empty(&self) -> bool {
        self.roots.is_empty()
    }

    /// The roots with a durable record.
    pub fn roots(&self) -> Vec<Cid> {
        self.roots.keys().collect()
    }

    /// The peer that announced `root`, when its durable record is present.
    pub(crate) fn source(&self, root: &Cid) -> Option<Option<String>> {
        self.roots
            .get(root)
            .map(|footprint| footprint.source.clone())
    }

    /// How many live registrations count against `source_peer`'s durable share.
    pub fn source_count(&self, source_peer: Option<&str>) -> usize {
        self.sources
            .get(&source_peer.map(str::to_owned))
            .unwrap_or_default()
    }

    /// Bytes of this source's live records, scope heads and retained evidence.
    pub fn source_bytes(&self, source_peer: &str) -> u64 {
        self.source_bytes.get(source_peer).unwrap_or_default()
    }

    /// Bytes of all live records, scope heads and retained evidence.
    pub fn total_bytes(&self) -> u64 {
        self.total_bytes.load(Ordering::Relaxed)
    }

    /// Publish absolute balances, not deltas against a possibly unseeded view.
    pub(super) fn bytes_changed(
        self: &Arc<Self>,
        total: u64,
        sources: Vec<(String, u64)>,
        rebuilt: bool,
    ) -> TxnCallback {
        let view = Arc::clone(self);
        Box::new(move || {
            if rebuilt {
                let previous: Vec<_> = view.source_bytes.keys().collect();
                for peer in previous {
                    view.source_bytes.remove(&peer);
                }
            }
            for (peer, held) in sources {
                if held == 0 {
                    view.source_bytes.remove(&peer);
                } else {
                    view.source_bytes.insert(peer, held);
                }
            }
            view.total_bytes.store(total, Ordering::Relaxed);
        })
    }

    /// How many roots are quarantined.
    pub fn quarantined(&self) -> usize {
        self.quarantined.load(Ordering::Relaxed)
    }

    pub(crate) fn set_quarantined(&self, count: usize) {
        self.quarantined.store(count, Ordering::Relaxed);
    }

    /// Counts one more quarantined root.
    pub(crate) fn count_quarantined(&self) {
        self.quarantined.fetch_add(1, Ordering::Relaxed);
    }

    /// Whether the head is its scope's durable current head, or links it.
    pub(crate) fn refreshes_or_supersedes(
        &self,
        root: Cid,
        parents: &[Cid],
        source_peer: Option<&str>,
        collection_id: &str,
        doc_id: &str,
        head_priority: Option<u64>,
    ) -> bool {
        Scope::of(root, source_peer, collection_id, doc_id, head_priority).is_some_and(
            |(scope, version)| {
                ScopeDecision::refreshes_or_supersedes(
                    version,
                    parents,
                    self.scope_heads.get(&scope),
                )
            },
        )
    }

    /// The commit of a registration of `root`, which retired `retired`.
    pub(super) fn registered(
        self: &Arc<Self>,
        root: Cid,
        record: &PersistedPendingDag,
        retired: Option<Cid>,
        charge: Charge,
    ) -> TxnCallback {
        let view = Arc::clone(self);
        let head = scope_head(root, record);
        let footprint = Footprint::of(record, charge);
        Box::new(move || {
            // The retired root shares the scope, whose head this one takes.
            if let Some(retired) = retired {
                view.release(&retired);
            }
            view.hold(root, footprint.clone());
            if let Some((scope, version)) = head.clone() {
                view.remember(scope, version);
            }
        })
    }

    /// The commit of a transition that took away `root` and its `record`, if
    /// it had one; a quarantine that is new to the store counts in the gauge.
    pub(super) fn removed(
        self: &Arc<Self>,
        root: Cid,
        record: Option<&PersistedPendingDag>,
        newly_quarantined: bool,
    ) -> TxnCallback {
        let scope = record
            .and_then(|record| scope_head(root, record))
            .map(|(scope, _)| scope);
        self.removed_in(root, scope, newly_quarantined)
    }

    /// The commit of a transition that took away `root`, whose record was in
    /// `scope`, if it was in one.
    pub(super) fn removed_in(
        self: &Arc<Self>,
        root: Cid,
        scope: Option<Scope>,
        newly_quarantined: bool,
    ) -> TxnCallback {
        let view = Arc::clone(self);
        Box::new(move || {
            view.release(&root);
            if let Some(scope) = &scope {
                if view
                    .scope_heads
                    .get(scope)
                    .is_some_and(|head| head.cid == root)
                {
                    view.scope_heads.remove(scope);
                }
            }
            if newly_quarantined {
                view.count_quarantined();
            }
        })
    }

    /// The commit of a quarantine that dropped `evicted` older records: the
    /// gauge is the number currently retained, so it moves by the net change.
    pub(super) fn quarantine_dropped(self: &Arc<Self>, evicted: usize) -> TxnCallback {
        let view = Arc::clone(self);
        Box::new(move || {
            for _ in 0..evicted {
                // Saturating: a decrement below zero means the gauge was never
                // seeded, and wrapping to `usize::MAX` would be worse than a
                // stale zero that the next install corrects.
                let _ =
                    view.quarantined
                        .try_update(Ordering::Relaxed, Ordering::Relaxed, |count| {
                            Some(count.saturating_sub(1))
                        });
            }
        })
    }

    /// The commit of a sweep that read `records`: the view becomes them.
    pub(super) async fn swept(
        self: &Arc<Self>,
        records: &[(Cid, PersistedPendingDag)],
        systemstore: &datastore::NamespaceView,
    ) -> datastore::Result<TxnCallback> {
        let view = Arc::clone(self);
        let roots: RapidHashSet<Cid> = records.iter().map(|(root, _)| *root).collect();
        let mut footprints = Vec::with_capacity(records.len());
        let mut budget = workers::Budget::new(1024);
        for (root, record) in records {
            let charge =
                shares::charge_of(systemstore, root, record.source_peer.as_deref()).await?;
            footprints.push((*root, Footprint::of(record, charge)));
            budget.spend(1).await;
        }
        let heads: Vec<(Scope, HeadVersion)> = records
            .iter()
            .filter_map(|(root, record)| scope_head(*root, record))
            .collect();
        Ok(Box::new(move || {
            let stale_roots: Vec<Cid> = view
                .roots
                .keys()
                .filter(|root| !roots.contains(root))
                .collect();
            for root in stale_roots {
                view.release(&root);
            }
            for (root, footprint) in &footprints {
                view.hold(*root, footprint.clone());
            }
            let stale_scopes: Vec<Scope> = view
                .scope_heads
                .iter()
                .filter(|(_, head)| !roots.contains(&head.cid))
                .map(|(scope, _)| scope)
                .collect();
            for scope in stale_scopes {
                view.scope_heads.remove(&scope);
            }
            for (scope, version) in &heads {
                view.remember(scope.clone(), *version);
            }
        }))
    }

    /// Gives `root` a record that takes `footprint`.
    fn hold(&self, root: Cid, footprint: Footprint) {
        if let Some(previous) = self.roots.insert(root, footprint.clone()) {
            if previous.payer() == footprint.payer() {
                return;
            }
            if let Some(peer) = previous.payer() {
                self.uncount(peer);
            }
        }
        if let Some(peer) = footprint.payer() {
            self.count(peer.clone());
        }
    }

    /// Takes `root`'s record away.
    fn release(&self, root: &Cid) {
        if let Some(previous) = self.roots.remove(root) {
            if let Some(peer) = previous.payer() {
                self.uncount(peer);
            }
        }
    }

    fn count(&self, source_peer: Option<String>) {
        let held = self.sources.get(&source_peer).unwrap_or_default();
        self.sources.insert(source_peer, held + 1);
    }

    fn uncount(&self, source_peer: &Option<String>) {
        match self.sources.get(source_peer) {
            Some(held) if held > 1 => {
                self.sources.insert(source_peer.clone(), held - 1);
            }
            Some(_) => {
                self.sources.remove(source_peer);
            }
            None => {}
        }
    }

    /// Keeps `version` as its scope's head unless a newer one is kept.
    fn remember(&self, scope: Scope, version: HeadVersion) {
        if self
            .scope_heads
            .get(&scope)
            .is_none_or(|current| version >= current)
        {
            self.scope_heads.insert(scope, version);
        }
    }
}

/// The scope and version of a record's head, if it belongs to a scope.
pub(super) fn scope_head(root: Cid, record: &PersistedPendingDag) -> Option<(Scope, HeadVersion)> {
    Scope::of(
        root,
        record.source_peer.as_deref(),
        &record.collection_id,
        &record.doc_id,
        record.head_priority,
    )
}
