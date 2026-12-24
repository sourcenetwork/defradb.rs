//! The durable registrations in the systemstore, each transition one engine
//! transaction.
//!
//! A live record sits at `/p2p/pending_dag/{root}` with the slot it holds;
//! the durable current head of each sender scope at
//! `/p2p/pending_dag_scope/{scope}`; a quarantined root at
//! `/p2p/quarantined_dag/{root}`; the slots under `/p2p/pending_dag_slot/`
//! ([`super::slots`]); each peer's share ([`super::shares`]); and the
//! sweep's stamp, which gives a sweep a commit of its own and so a place in
//! the receipt order.

use std::cmp::Reverse;
use std::collections::BinaryHeap;
use std::sync::Arc;

use async_trait::async_trait;
use cid::Cid;
use datastore::{BasicTxn, NamespaceView};
use rapidhash::{HashSetExt, RapidHashSet};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use storage::corekv::{IterOptions, Key, Reader, RetryOptions, Store};
use storage::keys::systemstore::{P2PPendingDagKey, P2PQuarantinedDagKey};
use storage::stores::Systemstore;
use storage::DynStore;

use super::bytes::{ByteChanges, TOTAL};
use super::meta::quarantine_meta;
use super::view::{scope_head, PersistedView};
use super::{
    shares, slots, Admission, PendingDagStorage, PersistedPendingDag, PersistedQuarantinedDag,
    Registration,
};
use crate::error::{Error, Result};
use crate::sync::head_scope::{HeadVersion, Scope, ScopeDecision};
use workers::Budget;

pub(super) const SCOPE_PREFIX: &[u8] = b"/p2p/pending_dag_scope/";
const SWEEP_KEY: &[u8] = b"/p2p/pending_dag_sweep";

type AttemptResult<T> = datastore::Result<T>;

/// `PendingDagStorage` over the systemstore keyspace.
pub struct PendingDagStore {
    store: DynStore,
    systemstore: Systemstore,
    retry: RetryOptions,
}

/// A live record as stored: the registration, the slot it holds, and whether
/// it was admitted while its root's quarantine evidence existed. A record
/// written before slots holds none; one written before the mark is not a
/// re-push.
#[derive(Deserialize)]
struct Stored {
    #[serde(flatten)]
    record: PersistedPendingDag,
    #[serde(default)]
    slot: Option<u64>,
    /// Admitted while the root's quarantine evidence existed: a re-push the
    /// store acknowledged, not a leftover of the rejection.
    #[serde(default)]
    repush: bool,
}

impl Stored {
    /// Older gossip deferrals could carry the mark without ever taking a
    /// slot. Beside evidence they are leftovers, not paid re-pushes.
    fn is_paid_repush(&self) -> bool {
        self.repush && self.slot.is_some()
    }
}

#[derive(Serialize)]
struct StoredRef<'a> {
    #[serde(flatten)]
    record: &'a PersistedPendingDag,
    #[serde(skip_serializing_if = "Option::is_none")]
    slot: Option<u64>,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    repush: bool,
}

impl PendingDagStore {
    pub fn new<S>(store: Arc<S>) -> Self
    where
        S: Store + 'static,
    {
        let systemstore = Systemstore::new(Arc::clone(&store));
        Self {
            systemstore,
            store: DynStore::from_arc(store),
            retry: storage::corekv::engine_retry_options(storage::corekv::DEFAULT_MAX_TXN_RETRIES),
        }
    }

    /// Re-run a conflicting transition up to `max_txn_retries` times, the
    /// node's `datastore.max_txn_retries`.
    pub fn with_max_txn_retries(mut self, max_txn_retries: u32) -> Self {
        self.retry = storage::corekv::engine_retry_options(max_txn_retries);
        self
    }

    /// Runs one transition as an engine transaction.
    async fn transition<T, F>(&self, body: F) -> Result<T>
    where
        T: storage::corekv::MaybeSend + 'static,
        F: TransitionCallback<T> + storage::corekv::MaybeSend + 'static,
    {
        datastore::transact(&self.store, self.retry, body)
            .await
            .map_err(|error| Error::Storage(error.to_string()))
    }

    /// A capacity refusal is a typed abort: even a decision made after
    /// staging a slot transfer, evidence eviction or retirement writes nothing.
    async fn admission<T, F>(&self, body: F) -> Result<T>
    where
        T: storage::corekv::MaybeSend + 'static,
        F: datastore::TransactCallback<T, T> + storage::corekv::MaybeSend + 'static,
    {
        match datastore::transact(&self.store, self.retry, body).await {
            Ok(value) | Err(datastore::Error::Abort(value)) => Ok(value),
            Err(error) => Err(Error::Storage(error.to_string())),
        }
    }

    async fn snapshot_txn(&self) -> Result<Box<dyn storage::corekv::Txn>> {
        self.systemstore
            .new_txn(true)
            .await
            .map_err(|e| Error::Storage(e.to_string()))
    }
}

#[cfg_attr(not(target_arch = "wasm32"), async_trait)]
#[cfg_attr(target_arch = "wasm32", async_trait(?Send))]
impl PendingDagStorage for PendingDagStore {
    async fn register(
        &self,
        registration: Registration<'_>,
        view: &Arc<PersistedView>,
    ) -> Result<Admission> {
        // The ticket is allocated outside the transaction: an allocation is
        // not undone by an abort, and a re-run reuses it.
        let ticket = match registration.capacity {
            Some(_) => slots::ticket(&self.systemstore)
                .await
                .map_err(|e| Error::Storage(e.to_string()))?,
            None => 0,
        };
        let root = registration.root;
        let parents = registration.parents.to_vec();
        let record = registration.record.clone();
        let capacity = registration.capacity.map(|slots| Capacity {
            slots,
            per_peer: registration.peer_capacity,
            ticket,
        });
        let view = Arc::clone(view);
        self.admission(move |txn| {
            let attempt = register(
                txn,
                root,
                parents.clone(),
                record.clone(),
                capacity,
                Arc::clone(&view),
            );
            Box::pin(async move {
                match attempt.await.map_err(datastore::Error::widen)? {
                    accepted @ Admission::Registered { .. } => Ok(accepted),
                    refused => Err(datastore::Error::Abort(refused)),
                }
            })
        })
        .await
    }

    async fn remove(&self, root_cid: &Cid, view: &Arc<PersistedView>) -> Result<bool> {
        let root = *root_cid;
        let view = Arc::clone(view);
        self.transition(move |txn| Box::pin(remove(txn, root, Arc::clone(&view))))
            .await
    }

    async fn quarantine(
        &self,
        root_cid: &Cid,
        entry: &PersistedQuarantinedDag,
        view: &Arc<PersistedView>,
    ) -> Result<bool> {
        let root = *root_cid;
        let entry = entry.clone();
        let view = Arc::clone(view);
        self.transition(move |txn| {
            Box::pin(quarantine(txn, root, entry.clone(), Arc::clone(&view)))
        })
        .await
    }

    async fn sweep(&self, view: &Arc<PersistedView>) -> Result<Vec<(Cid, PersistedPendingDag)>> {
        let view = Arc::clone(view);
        self.transition(move |txn| Box::pin(sweep(txn, Arc::clone(&view))))
            .await
    }

    async fn put(&self, root_cid: &Cid, record: &PersistedPendingDag) -> Result<()> {
        let key = record_key(root_cid);
        let value = encode(record, None, false).map_err(|e| Error::Storage(e.to_string()))?;
        self.transition(move |txn| {
            let (key, value) = (key.clone(), value.clone());
            Box::pin(async move {
                let systemstore = txn.systemstore();
                systemstore.set(&key, &value).await?;
                // Seeding bypasses admission. Recount before granting space.
                systemstore.delete(TOTAL).await?;
                Ok(())
            })
        })
        .await
    }

    async fn load_all(&self) -> Result<Vec<(Cid, PersistedPendingDag)>> {
        let txn = self.snapshot_txn().await?;
        let opts = IterOptions::new().with_prefix(P2PPendingDagKey::p2p_pending_dag_prefix());
        let mut iter = txn
            .iterator(opts)
            .await
            .map_err(|e| Error::Storage(e.to_string()))?;
        let mut records = Vec::new();
        while let Some(pair) = iter
            .next()
            .await
            .map_err(|e| Error::Storage(e.to_string()))?
        {
            if let Some((root, stored)) = decode_pair(&pair.key, &pair.value) {
                records.push((root, stored.record));
            }
        }
        iter.close()
            .await
            .map_err(|e| Error::Storage(e.to_string()))?;
        Ok(records)
    }

    async fn is_quarantined(&self, root_cid: &Cid) -> Result<bool> {
        let key = P2PQuarantinedDagKey::new(root_cid.to_string());
        let txn = self.snapshot_txn().await?;
        txn.has(&key.bytes())
            .await
            .map_err(|e| Error::Storage(e.to_string()))
    }

    async fn restorable(&self, root_cid: &Cid) -> Result<Option<PersistedPendingDag>> {
        let txn = self.snapshot_txn().await?;
        let Some(live) = txn
            .get(&record_key(root_cid))
            .await
            .map_err(|e| Error::Storage(e.to_string()))?
        else {
            return Ok(None);
        };
        let stored: Stored =
            defra_core::cbor::from_slice(&live).map_err(|e| Error::Storage(e.to_string()))?;
        if !stored.is_paid_repush() {
            let evidence = txn
                .get(&P2PQuarantinedDagKey::new(root_cid.to_string()).bytes())
                .await
                .map_err(|e| Error::Storage(e.to_string()))?;
            if evidence.is_some() {
                return Ok(None);
            }
        }
        Ok(Some(stored.record))
    }

    async fn upgrade_head_priority(
        &self,
        root_cid: &Cid,
        head_priority: u64,
        view: &Arc<PersistedView>,
    ) -> Result<bool> {
        let root = *root_cid;
        let view = Arc::clone(view);
        self.admission(move |txn| {
            let view = Arc::clone(&view);
            Box::pin(async move {
                let systemstore = txn.systemstore();
                // Only the record as it is now: one gone, or a leftover of a
                // rejection, is no longer the root's to restore; a re-push
                // keeps its mark. An upgrade never writes a record back.
                let Some(stored) = read_record(&systemstore, &root)
                    .await
                    .map_err(datastore::Error::widen)?
                else {
                    return Ok(false);
                };
                if !stored.is_paid_repush()
                    && quarantine_claims(&systemstore, &root)
                        .await
                        .map_err(datastore::Error::widen)?
                {
                    return Ok(false);
                }
                if stored.record.head_priority.is_some() {
                    return Ok(true);
                }
                let mut record = stored.record;
                record.head_priority = Some(head_priority);
                drop(systemstore);
                match register(txn, root, Vec::new(), record, None, view)
                    .await
                    .map_err(datastore::Error::widen)?
                {
                    Admission::Registered { .. } => Ok(true),
                    // The metadata is optional. Roll back the rewrite, not
                    // the right to restore the existing obligation.
                    _ => Err(datastore::Error::Abort(true)),
                }
            })
        })
        .await
    }

    async fn expire_quarantined(
        &self,
        now_unix_secs: u64,
        view: &Arc<PersistedView>,
    ) -> Result<usize> {
        let cutoff = now_unix_secs.saturating_sub(QUARANTINE_RETENTION_SECS);
        // Decided from the stored keys and values, streamed from a snapshot: a
        // store written before quarantine was bounded may hold any amount of
        // evidence, and a value this build cannot decode still takes its
        // stored bytes. Only the newest records that may survive are held.
        let txn = self.snapshot_txn().await?;
        let mut iter = txn
            .iterator(
                IterOptions::new().with_prefix(P2PQuarantinedDagKey::p2p_quarantined_dag_prefix()),
            )
            .await
            .map_err(|e| Error::Storage(e.to_string()))?;
        let (mut count, mut bytes, mut expired) = (0usize, 0usize, false);
        let mut newest: BinaryHeap<Reverse<(u64, Vec<u8>, usize)>> =
            BinaryHeap::with_capacity(MAX_QUARANTINED_DAGS + 1);
        let mut budget = Budget::new(1024);
        while let Some(pair) = iter
            .next()
            .await
            .map_err(|e| Error::Storage(e.to_string()))?
        {
            budget.spend(1).await;
            let size = pair.key.len() + pair.value.len();
            count += 1;
            bytes += size;
            // Count all stored bytes, but a row that cannot fit alone must
            // not take a place in the survivor heap.
            if size > MAX_QUARANTINED_BYTES {
                continue;
            }
            let Some(stamp) = quarantined_at(&pair.value).filter(|&stamp| stamp >= cutoff) else {
                expired = true;
                continue;
            };
            newest.push(Reverse((stamp, pair.key, size)));
            if newest.len() > MAX_QUARANTINED_DAGS {
                newest.pop();
            }
        }
        iter.close()
            .await
            .map_err(|e| Error::Storage(e.to_string()))?;
        if !expired && count <= MAX_QUARANTINED_DAGS && bytes <= MAX_QUARANTINED_BYTES {
            return Ok(0);
        }
        // The floor: newest first within the byte bound, the oldest eligible
        // record kept. Every record below it goes, as does every oversized
        // record. A record changed since is spared by its page's digest check.
        let survivors = newest.into_sorted_vec();
        let mut floor = (cutoff, Vec::new());
        let mut kept_bytes = 0usize;
        for Reverse((stamp, key, size)) in survivors {
            if kept_bytes + size > MAX_QUARANTINED_BYTES {
                break;
            }
            kept_bytes += size;
            floor = (stamp, key);
        }
        // In pages planned from that same snapshot, each deleted in its own
        // transaction and only as the snapshot saw it: a record changed since,
        // a refresh in the same second included, is not this decision's to
        // take. Neither the work nor what a page holds grows with the keyspace.
        let mut removed = 0usize;
        let mut after: Option<Vec<u8>> = None;
        loop {
            let mut opts =
                IterOptions::new().with_prefix(P2PQuarantinedDagKey::p2p_quarantined_dag_prefix());
            if let Some(after) = &after {
                let mut start = after.clone();
                start.push(0);
                opts = opts.with_start(start);
            }
            let mut doomed: Vec<(Vec<u8>, [u8; 32])> = Vec::new();
            let mut exhausted = true;
            let mut iter = txn
                .iterator(opts)
                .await
                .map_err(|e| Error::Storage(e.to_string()))?;
            while let Some(pair) = iter
                .next()
                .await
                .map_err(|e| Error::Storage(e.to_string()))?
            {
                budget.spend(1).await;
                if pair.key.len() + pair.value.len() > MAX_QUARANTINED_BYTES
                    || quarantined_at(&pair.value).is_none_or(|stamp| {
                        (stamp, pair.key.as_slice()) < (floor.0, floor.1.as_slice())
                    })
                {
                    doomed.push((pair.key.clone(), Sha256::digest(&pair.value).into()));
                }
                after = Some(pair.key);
                if doomed.len() == RETAIN_BATCH {
                    exhausted = false;
                    break;
                }
            }
            iter.close()
                .await
                .map_err(|e| Error::Storage(e.to_string()))?;
            if !doomed.is_empty() {
                let (doomed, view) = (Arc::new(doomed), Arc::clone(view));
                removed += self
                    .transition(move |txn| {
                        Box::pin(retain_page(txn, Arc::clone(&doomed), Arc::clone(&view)))
                    })
                    .await?;
            }
            if exhausted {
                return Ok(removed);
            }
        }
    }

    async fn quarantined_count(&self) -> Result<usize> {
        let txn = self.snapshot_txn().await?;
        let mut iter = txn
            .iterator(
                IterOptions::new().with_prefix(P2PQuarantinedDagKey::p2p_quarantined_dag_prefix()),
            )
            .await
            .map_err(|e| Error::Storage(e.to_string()))?;
        let mut budget = Budget::new(1024);
        let mut count = 0usize;
        while iter
            .next()
            .await
            .map_err(|e| Error::Storage(e.to_string()))?
            .is_some()
        {
            budget.spend(1).await;
            count += 1;
        }
        iter.close()
            .await
            .map_err(|e| Error::Storage(e.to_string()))?;
        Ok(count)
    }

    async fn load_quarantined(&self) -> Result<Vec<(Cid, PersistedQuarantinedDag)>> {
        let txn = self.snapshot_txn().await?;
        let opts =
            IterOptions::new().with_prefix(P2PQuarantinedDagKey::p2p_quarantined_dag_prefix());
        let mut iter = txn
            .iterator(opts)
            .await
            .map_err(|e| Error::Storage(e.to_string()))?;

        let mut records = Vec::new();
        while let Some(pair) = iter
            .next()
            .await
            .map_err(|e| Error::Storage(e.to_string()))?
        {
            let key_str = String::from_utf8_lossy(&pair.key);
            let Some(cid_str) = key_str.strip_prefix("/p2p/quarantined_dag/") else {
                continue;
            };
            let Ok(root_cid) = cid_str.parse::<Cid>() else {
                tracing::warn!(key = %key_str, "Skipping quarantined DAG with invalid CID key");
                continue;
            };
            match PersistedQuarantinedDag::from_bytes(&pair.value) {
                Ok(record) => records.push((root_cid, record)),
                Err(error) => {
                    tracing::warn!(
                        root_cid = %root_cid,
                        error = %error,
                        "Skipping undecodable quarantined DAG record"
                    );
                }
            }
        }
        iter.close()
            .await
            .map_err(|e| Error::Storage(e.to_string()))?;
        Ok(records)
    }

    async fn remove_quarantined(&self, root_cid: &Cid, view: &Arc<PersistedView>) -> Result<()> {
        let root = *root_cid;
        let key = P2PQuarantinedDagKey::new(root.to_string()).bytes();
        let view = Arc::clone(view);
        self.transition(move |txn| {
            let key = key.clone();
            let view = Arc::clone(&view);
            Box::pin(async move {
                let systemstore = txn.systemstore();
                let Some(value) = systemstore.get(&key).await? else {
                    return Ok(());
                };
                let slot = evidence_slot(&systemstore, &root, &value).await?;
                let mut dropped = Dropped::default();
                drop_evidence(&systemstore, &root, &key, slot, &mut dropped).await?;
                drop(systemstore);
                dropped.commit(txn, &view, false).await?;
                Ok(())
            })
        })
        .await
    }
}

/// How many quarantine records one page of retention deletes.
const RETAIN_BATCH: usize = 256;

/// One page of retention: deletes each record at a doomed key that still
/// holds the value retention decided on, by its digest, holding only keys,
/// digests and slots. Returns how many it dropped.
async fn retain_page(
    txn: &mut BasicTxn,
    doomed: Arc<Vec<(Vec<u8>, [u8; 32])>>,
    view: Arc<PersistedView>,
) -> AttemptResult<usize> {
    let systemstore = txn.systemstore();
    let mut dropped = Dropped::default();
    for (key, digest) in doomed.iter() {
        let Some(value) = systemstore.get(key).await? else {
            continue;
        };
        if Sha256::digest(&value).as_slice() != digest {
            continue;
        }
        match quarantined_root(key) {
            Some(root) => {
                let slot = evidence_slot(&systemstore, &root, &value).await?;
                drop_evidence(&systemstore, &root, key, slot, &mut dropped).await?;
            }
            None => {
                dropped.bytes.subtract(key, &value);
                systemstore.delete(key).await?;
                dropped.evidence += 1;
            }
        }
    }
    let removed = dropped.evidence;
    drop(systemstore);
    dropped.commit(txn, &view, false).await?;
    Ok(removed)
}

/// What a root new to the store may take: one of `slots` slots, probed from
/// `ticket`, and one of the `per_peer` records of its peer's share.
#[derive(Clone, Copy)]
struct Capacity {
    slots: usize,
    per_peer: usize,
    ticket: u64,
}

/// Registers `root`, which links `parents`: decides against the durable
/// current head of its scope, retires it when `root` links it, takes a slot
/// and a charge to its peer's share, and writes the record and, unless the
/// scope keeps a newer one, the scope's new head.
async fn register(
    txn: &mut BasicTxn,
    root: Cid,
    parents: Vec<Cid>,
    record: PersistedPendingDag,
    capacity: Option<Capacity>,
    view: Arc<PersistedView>,
) -> AttemptResult<Admission> {
    let systemstore = txn.systemstore();
    let head = scope_head(root, &record);
    let mut current = None;
    let retired = match &head {
        None => None,
        Some((scope, version)) => {
            current = read_head(&systemstore, &scope.key(SCOPE_PREFIX)).await?;
            match ScopeDecision::of(*version, &parents, current) {
                ScopeDecision::Supersedes(older) => Some(older),
                ScopeDecision::Current | ScopeDecision::Independent => None,
            }
        }
    };
    // A root already quarantined keeps the slot and charge its evidence holds:
    // re-registering must reuse them, not take a second of either.
    let quarantined = quarantined_slot(&systemstore, &root).await?;
    // Quarantine records, and leftovers with them, that leave the store in
    // this transaction to make room for a slot stamp.
    let mut dropped = Dropped::default();
    // A parent whose capacity is not inherited is retired only once this
    // root's own record is written: stamping the parent's slot on its evidence
    // can evict other evidence, and evicting this root's evidence must not
    // return capacity this root's live record still uses.
    let mut release_parent = None;
    // A leftover with no slot holds no capacity: its re-push is admitted as a
    // root new to the store, by the same decision, inheritance included.
    let own = read_record(&systemstore, &root)
        .await?
        .filter(|own| quarantined.is_none() || own.slot.is_some());
    let evidence_slot = quarantined.flatten();
    // A legacy slot is not by itself a peer admission. Check the payer
    // before repairing a missing marker or retiring a predecessor.
    let mut reused_charge = if quarantined.is_some() && (own.is_some() || evidence_slot.is_some()) {
        Some(shares::charge_of(&systemstore, &root, record.source_peer.as_deref()).await?)
    } else {
        None
    };
    if let Some(slot) = evidence_slot {
        // A live row may already supply the slot. Validate the evidence
        // reference either way, but only repair a marker we will use.
        let restore_missing = reused_charge != Some(shares::Charge::Uncharged)
            && own.as_ref().is_none_or(|own| own.slot == Some(slot));
        slots::validate_evidence_owner(&systemstore, slot, &root, restore_missing).await?;
    }
    if reused_charge == Some(shares::Charge::Uncharged) {
        return Ok(Admission::AtPeerCapacity);
    }
    let mut fresh_charge = false;
    let slot = match &own {
        None if evidence_slot.is_some() => {
            release_parent = retired;
            evidence_slot
        }
        Some(own) => {
            release_parent = retired;
            own.slot
        }
        None => {
            // Decide admission before retiring anything: a refusal must commit
            // no write, so the parent is discharged only once capacity is ours.
            let inherited = match retired {
                Some(older) => {
                    inherit_paid(
                        &systemstore,
                        &older,
                        &root,
                        record.source_peer.as_deref(),
                        &mut dropped.bytes,
                    )
                    .await?
                }
                None => None,
            };
            match inherited {
                Some((slot, charge)) => {
                    reused_charge = Some(charge);
                    Some(slot)
                }
                None => {
                    let slot = match capacity {
                        Some(capacity) => {
                            match take_new(&systemstore, &root, &record, capacity).await? {
                                Ok(slot) => {
                                    fresh_charge = true;
                                    Some(slot)
                                }
                                Err(refused) => return Ok(refused),
                            }
                        }
                        // Gossip's byte budget cannot pay for a re-push. Without
                        // a slot to reuse or inherit, refuse before publishing
                        // a live record that a later PushLog could acknowledge.
                        None if quarantined.is_some() => return Ok(Admission::AtCapacity),
                        None => None,
                    };
                    // Admission succeeded: the parent's live obligation goes
                    // even though we did not take its capacity. Discharging with
                    // release keeps whatever its evidence still holds.
                    release_parent = retired;
                    slot
                }
            }
        }
    };
    let repush = slot.is_some() && (quarantined.is_some() || own.is_some_and(|own| own.repush));
    dropped
        .bytes
        .set(
            &systemstore,
            &record_key(&root),
            &encode(&record, slot, repush)?,
        )
        .await?;
    // Capacity acquired for a root whose evidence still exists is recorded on
    // that evidence too, so it is returned when the evidence goes.
    if let Some(slot) = slot {
        stamp_evidence_slot(&systemstore, &root, slot, &mut dropped).await?;
    }
    if let Some(older) = release_parent {
        discharge(&systemstore, &older, true, &mut dropped).await?;
    }
    if let Some((scope, version)) = &head {
        if retired.is_some() || current.is_none_or(|current| *version >= current) {
            dropped
                .bytes
                .set(&systemstore, &scope.key(SCOPE_PREFIX), &version.to_bytes())
                .await?;
        }
    }
    let charge = if fresh_charge {
        shares::Charge::Source
    } else if let Some(charge) = reused_charge {
        charge
    } else if slot.is_some() {
        shares::charge_of(&systemstore, &root, record.source_peer.as_deref()).await?
    } else {
        shares::Charge::Uncharged
    };
    drop(systemstore);
    if let Some(refused) = dropped.commit(txn, &view, true).await? {
        return Ok(refused);
    }
    on_commit(txn, view.registered(root, &record, retired, charge))?;
    Ok(Admission::Registered { retired })
}

/// Only a slot and a charge together can pass to a child. A pre-shares
/// parent may hold a slot alone; leave it intact until fresh admission.
/// A deferred gossip parent has no slot, so its child needs its own.
async fn inherit_paid(
    systemstore: &NamespaceView,
    older: &Cid,
    root: &Cid,
    source: Option<&str>,
    bytes: &mut ByteChanges,
) -> datastore::Result<Option<(u64, shares::Charge)>> {
    if quarantine_claims(systemstore, older).await? {
        return Ok(None);
    }
    let Some(Stored {
        record,
        slot: Some(slot),
        ..
    }) = read_record(systemstore, older).await?
    else {
        return Ok(None);
    };
    let charge = shares::charge_of(systemstore, older, source).await?;
    if charge == shares::Charge::Uncharged {
        return Ok(None);
    }
    delete_live(systemstore, older, &record_key(older), &record, bytes).await?;
    slots::assign(systemstore, slot, root).await?;
    shares::hand_over(systemstore, older, root).await?;
    Ok(Some((slot, charge)))
}

/// Claim a free slot for `root` and charge its peer. Refuse without writing
/// if the peer has used its share or no slot is available.
async fn take_new(
    systemstore: &NamespaceView,
    root: &Cid,
    record: &PersistedPendingDag,
    capacity: Capacity,
) -> datastore::Result<std::result::Result<u64, Admission>> {
    let source_peer = record.source_peer.as_deref();
    let held = shares::held(systemstore, source_peer).await?;
    if held >= capacity.per_peer.max(1) as u64 {
        return Ok(Err(Admission::AtPeerCapacity));
    }
    let Some(slot) = slots::claim(systemstore, root, capacity.ticket, capacity.slots).await? else {
        return Ok(Err(Admission::AtCapacity));
    };
    shares::charge(systemstore, root, source_peer, held).await?;
    Ok(Ok(slot))
}

/// Deletes `root`'s record, frees its slot and gives its charge back; the
/// value is whether it had a record.
async fn remove(txn: &mut BasicTxn, root: Cid, view: Arc<PersistedView>) -> AttemptResult<bool> {
    let systemstore = txn.systemstore();
    let mut dropped = Dropped::default();
    let discharged = discharge(&systemstore, &root, true, &mut dropped).await?;
    drop(systemstore);
    let had_record = discharged.is_some();
    if let Some(stored) = discharged {
        on_commit(txn, view.removed(root, Some(&stored.record), false))?;
    }
    dropped.commit(txn, &view, false).await?;
    Ok(had_record)
}

/// How long a quarantine record is kept, in seconds. Evidence older than this
/// is no longer useful, and its root's capacity is returned with it.
pub(super) const QUARANTINE_RETENTION_SECS: u64 = 7 * 24 * 60 * 60;

/// How many quarantine records may be kept, and how many bytes they may hold.
/// A record is forensic evidence, so keeping the most recent ones is enough.
pub(crate) const MAX_QUARANTINED_DAGS: usize = 1024;

/// Upper bound on the bytes all quarantine records may hold together.
pub(crate) const MAX_QUARANTINED_BYTES: usize = 4 * 1024 * 1024;

/// Count and bytes of every quarantine record.
async fn quarantined_totals(
    systemstore: &NamespaceView,
    budget: &mut Budget,
) -> datastore::Result<(usize, usize)> {
    // A validated scan: another writer's quarantine between this read and the
    // commit makes the transaction re-run, so two writers cannot spend the same
    // headroom.
    let opts = IterOptions::new()
        .with_prefix(P2PQuarantinedDagKey::p2p_quarantined_dag_prefix())
        .with_validation(true);
    let mut iter = systemstore.iterator(opts).await?;
    let mut count = 0;
    let mut bytes = 0;
    while let Some(pair) = iter.next().await? {
        budget.spend(1).await;
        count += 1;
        bytes += pair.key.len() + pair.value.len();
    }
    iter.close().await?;
    Ok((count, bytes))
}

type QuarantineVictim = (Option<u64>, Vec<u8>, usize, Option<Option<u64>>);

/// Unreadable evidence first, then stamp/key order. A capped store fits in one batch;
/// a legacy store may take more scans but never more victim metadata at once.
/// A victim carries its stored size and its slot (`None` if unreadable).
async fn oldest_quarantined_batch(
    systemstore: &NamespaceView,
    skip: &[u8],
    budget: &mut Budget,
) -> datastore::Result<Vec<QuarantineVictim>> {
    let opts = IterOptions::new()
        .with_prefix(P2PQuarantinedDagKey::p2p_quarantined_dag_prefix())
        .with_validation(true);
    let mut iter = systemstore.iterator(opts).await?;
    let mut oldest = BinaryHeap::new();
    while let Some(pair) = iter.next().await? {
        budget.spend(1).await;
        if pair.key.as_slice() == skip {
            continue;
        }
        let meta = quarantine_meta(&pair.value);
        let stamp = meta.map(|meta| meta.quarantined_at_unix_secs);
        let size = pair.key.len() + pair.value.len();
        let victim = (stamp, pair.key, size, meta.map(|meta| meta.slot));
        if oldest.len() < MAX_QUARANTINED_DAGS {
            oldest.push(victim);
        } else if let Some(mut newest) = oldest.peek_mut() {
            if victim < *newest {
                *newest = victim;
            }
        }
    }
    iter.close().await?;
    Ok(oldest.into_sorted_vec())
}

/// Zero is a readable timestamp, not a sentinel for undecodable evidence.
fn quarantined_at(value: &[u8]) -> Option<u64> {
    quarantine_meta(value).map(|meta| meta.quarantined_at_unix_secs)
}

/// Retention hashes the whole stored value. Give each write its own identity,
/// even when a re-push reproduces the same evidence in the same second or the
/// old row was removed in between. Readers of the original map ignore the ID.
#[derive(Serialize)]
struct StoredEvidenceRef<'a> {
    #[serde(flatten)]
    evidence: &'a PersistedQuarantinedDag,
    #[serde(with = "serde_bytes")]
    write_id: [u8; 16],
}

pub(crate) fn encode_evidence(evidence: &PersistedQuarantinedDag) -> datastore::Result<Vec<u8>> {
    defra_core::cbor::to_vec(&StoredEvidenceRef {
        evidence,
        write_id: uuid::Uuid::new_v4().into_bytes(),
    })
    .map_err(|error| datastore::Error::Engine(storage::corekv::Error::Other(error.to_string())))
}

/// Writes `root`'s quarantine record and deletes its live record; the value is
/// whether it was quarantined before.
async fn quarantine(
    txn: &mut BasicTxn,
    root: Cid,
    mut entry: PersistedQuarantinedDag,
    view: Arc<PersistedView>,
) -> AttemptResult<bool> {
    let systemstore = txn.systemstore();
    let key = P2PQuarantinedDagKey::new(root.to_string()).bytes();
    let previous = systemstore.get(&key).await?;
    let already = previous.is_some();
    // The slot comes from durable records only: the earlier quarantine record,
    // read through its owner when it cannot be read itself, else the live
    // record, whose slot becomes the quarantine record's. Never from the
    // caller's entry, which may be a stale copy of a record the store
    // returned. Capacity is returned only when this root has no record left.
    let owned_slot = read_record(&systemstore, &root)
        .await?
        .and_then(|stored| stored.slot);
    let previous_slot = match previous.as_deref() {
        Some(value) => evidence_slot(&systemstore, &root, value).await?,
        None => None,
    };
    entry.slot = previous_slot.or(owned_slot);
    let entry = encode_evidence(&entry)?;
    // Every write is bounded, including one with no room to make: an oversized
    // rejection retires its live obligation without evicting unrelated
    // evidence, which could never make room for a record that cannot fit.
    let budget = MAX_QUARANTINED_BYTES.saturating_sub(key.len());
    let mut dropped = Dropped::default();
    if entry.len() > budget {
        drop(systemstore);
        let discharged = discharge(&txn.systemstore(), &root, true, &mut dropped).await?;
        on_commit(
            txn,
            view.removed(
                root,
                discharged.as_ref().map(|stored| &stored.record),
                false,
            ),
        )?;
        dropped.commit(txn, &view, false).await?;
        return Ok(already);
    }
    // Quarantine is forensics, not an obligation: it is bounded by count and by
    // bytes, so a peer cannot bank unbounded durable state by producing
    // deterministic merge rejections. The oldest record is dropped to make
    // room, since a record that must be kept is a record that should be live.
    make_quarantine_room(
        &systemstore,
        &key,
        previous.as_deref(),
        key.len() + entry.len(),
        &mut dropped,
    )
    .await?;
    // The live record goes, but its slot and charge stay with the quarantine
    // record: freeing them here would let a peer refill its own allowance by
    // failing, one rejection at a time.
    let discharged = discharge(&systemstore, &root, false, &mut dropped).await?;
    if let Some(previous) = previous.as_deref() {
        dropped.bytes.subtract(&key, previous);
    }
    dropped.bytes.add(&key, &entry);
    systemstore.set(&key, &entry).await?;
    drop(systemstore);
    on_commit(
        txn,
        view.removed(
            root,
            discharged.as_ref().map(|stored| &stored.record),
            !already,
        ),
    )?;
    dropped.commit(txn, &view, false).await?;
    Ok(already)
}

/// Evicts the oldest quarantine records other than `key` until a record of
/// `footprint` bytes at `key` fits both bounds. `replaced` is the record
/// already at `key`: it is credited, never evicted, since evicting it would
/// subtract it twice and free capacity it still owns. Returns whether the
/// record now fits.
async fn make_quarantine_room(
    systemstore: &NamespaceView,
    key: &[u8],
    replaced: Option<&[u8]>,
    footprint: usize,
    dropped: &mut Dropped,
) -> datastore::Result<bool> {
    // One budget across the totals and every victim scan of this write.
    let mut budget = Budget::new(1024);
    let (mut count, mut bytes) = quarantined_totals(systemstore, &mut budget).await?;
    if let Some(previous) = replaced {
        bytes = bytes.saturating_sub(key.len() + previous.len());
        count = count.saturating_sub(1);
    }
    let available_bytes = MAX_QUARANTINED_BYTES - footprint;
    while count >= MAX_QUARANTINED_DAGS || bytes > available_bytes {
        let victims = oldest_quarantined_batch(systemstore, key, &mut budget).await?;
        if victims.is_empty() {
            return Ok(false);
        }
        for (_, old_key, size, slot) in victims {
            match quarantined_root(&old_key) {
                Some(root) => {
                    let slot = match slot {
                        Some(slot) => slot,
                        None => slots::owned_by(systemstore, &root).await?,
                    };
                    drop_evidence(systemstore, &root, &old_key, slot, dropped).await?;
                }
                None => {
                    dropped.bytes.delete(systemstore, &old_key).await?;
                    dropped.evidence += 1;
                }
            }
            count = count.saturating_sub(1);
            bytes = bytes.saturating_sub(size);
            if count < MAX_QUARANTINED_DAGS && bytes <= available_bytes {
                return Ok(true);
            }
        }
    }
    Ok(true)
}

/// Free `root`'s slot and charge when no live or quarantine record claims it.
async fn release_if_last(
    systemstore: &NamespaceView,
    root: &Cid,
    live_key: &[u8],
    slot: Option<u64>,
) -> datastore::Result<()> {
    if systemstore.has(live_key).await? || quarantine_claims(systemstore, root).await? {
        return Ok(());
    }
    shares::give_back(systemstore, root).await?;
    if let Some(slot) = slot {
        slots::free_if_owned(systemstore, slot, root).await?;
    }
    Ok(())
}

/// A transition's byte changes and the extra removals its commit publishes:
/// quarantine evidence and the live leftovers that went with it.
#[derive(Default)]
struct Dropped {
    bytes: ByteChanges,
    evidence: usize,
    leftovers: Vec<(Cid, Option<Scope>)>,
}

impl Dropped {
    async fn commit(
        self,
        txn: &mut BasicTxn,
        view: &Arc<PersistedView>,
        admitting: bool,
    ) -> datastore::Result<Option<Admission>> {
        if let Some(refused) = self.bytes.publish(txn, view, admitting).await? {
            return Ok(Some(refused));
        }
        for (root, scope) in self.leftovers {
            on_commit(txn, view.removed_in(root, scope, false))?;
        }
        if self.evidence > 0 {
            on_commit(txn, view.quarantine_dropped(self.evidence))?;
        }
        Ok(None)
    }
}

/// Deletes `root`'s quarantine record at `key`, which held `slot`, by expiry,
/// eviction or removal. A live record beside it that is a leftover of the
/// rejection, not a re-push admitted since, goes with it: nothing ever
/// acknowledged it after the rejection, and without its only rejection marker
/// a sweep would re-drive it. A re-push or a live record this build cannot
/// classify stays, holding its slot and charge. Capacity returns once no
/// record claims the root.
async fn drop_evidence(
    systemstore: &NamespaceView,
    root: &Cid,
    key: &[u8],
    slot: Option<u64>,
    dropped: &mut Dropped,
) -> datastore::Result<()> {
    dropped.bytes.delete(systemstore, key).await?;
    dropped.evidence += 1;
    let live_key = record_key(root);
    if let Some(value) = systemstore.get(&live_key).await? {
        let live: Stored = match defra_core::cbor::from_slice(&value) {
            Ok(live) => live,
            Err(_) => {
                tracing::warn!(
                    root_cid = %root,
                    "Keeping undecodable live pending DAG record while dropping quarantine evidence"
                );
                return Ok(());
            }
        };
        if live.is_paid_repush() {
            return Ok(());
        }
        delete_live(
            systemstore,
            root,
            &live_key,
            &live.record,
            &mut dropped.bytes,
        )
        .await?;
        if let Some(live_slot) = live.slot.filter(|live| Some(*live) != slot) {
            slots::free_if_owned(systemstore, live_slot, root).await?;
        }
        let scope = scope_head(*root, &live.record).map(|(scope, _)| scope);
        dropped.leftovers.push((*root, scope));
    }
    release_if_last(systemstore, root, &live_key, slot).await
}

/// Whether a quarantine record claims `root`, and the slot it holds: `None`
/// for no record, `Some(None)` for evidence that holds no slot.
async fn quarantined_slot(
    systemstore: &NamespaceView,
    root: &Cid,
) -> datastore::Result<Option<Option<u64>>> {
    let key = P2PQuarantinedDagKey::new(root.to_string()).bytes();
    let Some(value) = systemstore.get(&key).await? else {
        return Ok(None);
    };
    Ok(Some(evidence_slot(systemstore, root, &value).await?))
}

/// The slot `root`'s evidence `value` holds. Evidence whose stamp and slot
/// cannot be read is not taken to hold none: the slot the root owns, if any,
/// is read from the slots, so capacity it paid for is neither stranded when
/// the evidence goes nor paid a second time by its re-push.
async fn evidence_slot(
    systemstore: &NamespaceView,
    root: &Cid,
    value: &[u8],
) -> datastore::Result<Option<u64>> {
    match quarantine_meta(value) {
        Some(meta) => Ok(meta.slot),
        None => slots::owned_by(systemstore, root).await,
    }
}

/// Whether a quarantine record still claims `root`.
async fn quarantine_claims(systemstore: &NamespaceView, root: &Cid) -> datastore::Result<bool> {
    let key = P2PQuarantinedDagKey::new(root.to_string()).bytes();
    systemstore.has(&key).await
}

/// The root a quarantine key names.
fn quarantined_root(key: &[u8]) -> Option<Cid> {
    let key_str = String::from_utf8_lossy(key);
    let cid_str = key_str.strip_prefix("/p2p/quarantined_dag/")?;
    cid_str.parse::<Cid>().ok()
}

/// Reads every live record with a validated scan, so a record that comes or
/// goes before the sweep commits makes it run again, and stamps the sweep so
/// it commits with a receipt of its own.
///
/// A leftover, a live record an earlier build left beside its root's
/// quarantine record, is retired in this same transaction, its slot passing
/// to the evidence: the view the sweep builds never holds one, so nothing
/// acknowledges it, and nothing acts later on a copy read before it went.
async fn sweep(
    txn: &mut BasicTxn,
    view: Arc<PersistedView>,
) -> AttemptResult<Vec<(Cid, PersistedPendingDag)>> {
    let systemstore = txn.systemstore();
    let opts = IterOptions::new()
        .with_prefix(P2PPendingDagKey::p2p_pending_dag_prefix())
        .with_validation(true);
    let mut iter = systemstore.iterator(opts).await?;
    let mut scanned = Vec::new();
    let mut dropped = Dropped::default();
    let mut budget = Budget::new(1024);
    while let Some(pair) = iter.next().await.map_err(datastore::Error::Engine)? {
        dropped.bytes.add(&pair.key, &pair.value);
        if let Some((root, stored)) = decode_pair(&pair.key, &pair.value) {
            scanned.push((root, stored));
        }
        budget.spend(1).await;
    }
    iter.close().await.map_err(datastore::Error::Engine)?;
    dropped.bytes.complete_sweep(&systemstore).await?;
    let mut retired = RapidHashSet::new();
    for (root, stored) in &scanned {
        if !stored.is_paid_repush() && quarantine_claims(&systemstore, root).await? {
            discharge(&systemstore, root, true, &mut dropped).await?;
            retired.insert(*root);
        }
    }
    // Stamping a retired leftover's slot can evict other evidence, and with
    // it another leftover: neither is a record any more.
    retired.extend(dropped.leftovers.iter().map(|(root, _)| *root));
    let records: Vec<(Cid, PersistedPendingDag)> = scanned
        .into_iter()
        .filter(|(root, _)| !retired.contains(root))
        .map(|(root, stored)| (root, stored.record))
        .collect();
    let stamp = systemstore
        .get(SWEEP_KEY)
        .await?
        .and_then(|bytes| <[u8; 8]>::try_from(bytes.as_ref()).ok())
        .map_or(0, u64::from_be_bytes);
    systemstore
        .set(SWEEP_KEY, &stamp.wrapping_add(1).to_be_bytes())
        .await?;
    let publish = view.swept(&records, &systemstore).await?;
    drop(systemstore);
    on_commit(txn, publish)?;
    dropped.commit(txn, &view, false).await?;
    Ok(records)
}

/// What stamping a slot on stored evidence takes.
#[derive(Debug, PartialEq, Eq)]
pub(super) enum Stamp {
    /// The evidence already holds a slot: whether it is the one to stamp.
    Held(bool),
    /// The evidence, re-encoded to carry the slot.
    Rewrite(Vec<u8>),
    /// The evidence cannot be read, so nothing can be recorded on it.
    Unreadable,
}

/// What stamping `slot` on the stored evidence `value` takes. A slot already
/// held is decided from the stamp and slot alone; only evidence that needs the
/// slot written is decoded whole.
pub(super) fn stamp_decision(value: &[u8], slot: u64) -> datastore::Result<Stamp> {
    match quarantine_meta(value) {
        None => return Ok(Stamp::Unreadable),
        Some(meta) => {
            if let Some(held) = meta.slot {
                return Ok(Stamp::Held(held == slot));
            }
        }
    }
    let Ok(mut evidence) = PersistedQuarantinedDag::from_bytes(value) else {
        return Ok(Stamp::Unreadable);
    };
    evidence.slot = Some(slot);
    encode_evidence(&evidence).map(Stamp::Rewrite)
}

/// What stamping a slot left on a root's quarantine evidence.
#[derive(Debug, PartialEq, Eq)]
enum Stamped {
    /// The evidence holds the slot.
    Holds,
    /// No evidence, evidence holding another slot, or evidence dropped for
    /// want of room.
    Not,
    /// Evidence that cannot be read whole, so it can record no slot.
    Unreadable,
}

/// Records `slot` on `root`'s quarantine evidence when the evidence carries
/// none, within the quarantine budget, so the slot is returned when the
/// evidence goes.
async fn stamp_evidence_slot(
    systemstore: &NamespaceView,
    root: &Cid,
    slot: u64,
    dropped: &mut Dropped,
) -> datastore::Result<Stamped> {
    let key = P2PQuarantinedDagKey::new(root.to_string()).bytes();
    let Some(value) = systemstore.get(&key).await? else {
        return Ok(Stamped::Not);
    };
    let encoded = match stamp_decision(&value, slot)? {
        Stamp::Held(true) => return Ok(Stamped::Holds),
        Stamp::Held(false) => return Ok(Stamped::Not),
        Stamp::Unreadable => return Ok(Stamped::Unreadable),
        Stamp::Rewrite(encoded) => encoded,
    };
    // The stamp can grow the record, so it is held to the same byte budget as
    // any other quarantine write. Evidence that could not fit even alone is
    // dropped without evicting any other record, which could never make room
    // for it; evidence that cannot fit after eviction is dropped too.
    let fits = key.len() + encoded.len() <= MAX_QUARANTINED_BYTES
        && make_quarantine_room(
            systemstore,
            &key,
            Some(&value),
            key.len() + encoded.len(),
            dropped,
        )
        .await?;
    dropped.bytes.subtract(&key, &value);
    if fits {
        dropped.bytes.add(&key, &encoded);
        systemstore.set(&key, &encoded).await?;
    } else {
        systemstore.delete(&key).await?;
        dropped.evidence += 1;
    }
    Ok(if fits { Stamped::Holds } else { Stamped::Not })
}

/// Deletes `root`'s record, its scope's head when that is `root`, and, with
/// `release`, its slot and its charge, which a root that takes over its
/// scope from it takes otherwise. Returns what was stored.
async fn discharge(
    systemstore: &NamespaceView,
    root: &Cid,
    release: bool,
    dropped: &mut Dropped,
) -> datastore::Result<Option<Stored>> {
    let Some(stored) = read_record(systemstore, root).await? else {
        return Ok(None);
    };
    delete_live(
        systemstore,
        root,
        &record_key(root),
        &stored.record,
        &mut dropped.bytes,
    )
    .await?;
    if release {
        // Capacity returns only when no record at all claims this root. A slot
        // only this live record named passes to evidence that still exists, so
        // it is returned when the evidence goes; evidence that cannot take it is
        // dropped. Evidence that cannot be read whole can record no slot and
        // must not keep the charge without one, so it goes too. The charge
        // stays while any evidence remains.
        let stamped = match stored.slot {
            Some(slot) => stamp_evidence_slot(systemstore, root, slot, dropped).await?,
            None => Stamped::Not,
        };
        if stamped != Stamped::Holds {
            if let Some(slot) = stored.slot {
                slots::free_if_owned(systemstore, slot, root).await?;
            }
        }
        if stamped == Stamped::Unreadable {
            dropped
                .bytes
                .delete(
                    systemstore,
                    &P2PQuarantinedDagKey::new(root.to_string()).bytes(),
                )
                .await?;
            dropped.evidence += 1;
        }
        if !quarantine_claims(systemstore, root).await? {
            shares::give_back(systemstore, root).await?;
        }
    }
    Ok(Some(stored))
}

/// Deletes an already decoded live record and its scope's head when that is
/// `root`, releasing nothing.
async fn delete_live(
    systemstore: &NamespaceView,
    root: &Cid,
    key: &[u8],
    record: &PersistedPendingDag,
    bytes: &mut ByteChanges,
) -> datastore::Result<()> {
    bytes.delete(systemstore, key).await?;
    if let Some((scope, _)) = scope_head(*root, record) {
        let key = scope.key(SCOPE_PREFIX);
        if read_head(systemstore, &key)
            .await?
            .is_some_and(|head| head.cid == *root)
        {
            bytes.delete(systemstore, &key).await?;
        }
    }
    Ok(())
}

async fn read_record(systemstore: &NamespaceView, root: &Cid) -> datastore::Result<Option<Stored>> {
    let Some(bytes) = systemstore.get(&record_key(root)).await? else {
        return Ok(None);
    };
    defra_core::cbor::from_slice(&bytes)
        .map(Some)
        .map_err(|error| {
            datastore::Error::Engine(storage::corekv::Error::Other(format!(
                "the pending DAG record of {root} cannot be decoded: {error}"
            )))
        })
}

async fn read_head(
    systemstore: &NamespaceView,
    key: &[u8],
) -> datastore::Result<Option<HeadVersion>> {
    Ok(systemstore
        .get(key)
        .await?
        .and_then(|bytes| HeadVersion::from_bytes(&bytes)))
}

pub(super) fn on_commit(
    txn: &mut BasicTxn,
    callback: storage::corekv::TxnCallback,
) -> datastore::Result<()> {
    txn.on_commit(storage::corekv::OnCommit::Ordered(callback))
}

fn record_key(root: &Cid) -> Vec<u8> {
    P2PPendingDagKey::new(root.to_string()).bytes()
}

/// The bytes `root`'s record writes: its key and value, and its sender
/// scope's head key and value when it has a scope.
#[cfg(test)]
pub(crate) fn footprint(root: &Cid, record: &PersistedPendingDag) -> u64 {
    let value = encode(record, None, false).unwrap().len();
    let scope = scope_head(*root, record).map_or(0, |(scope, version)| {
        scope.key(SCOPE_PREFIX).len() + version.to_bytes().len()
    });
    (record_key(root).len() + value + scope) as u64
}

fn encode(
    record: &PersistedPendingDag,
    slot: Option<u64>,
    repush: bool,
) -> datastore::Result<Vec<u8>> {
    defra_core::cbor::to_vec(&StoredRef {
        record,
        slot,
        repush,
    })
    .map_err(|error| datastore::Error::Engine(storage::corekv::Error::Other(error.to_string())))
}

/// A scanned record, or `None`, reported, for a key or value it cannot read.
fn decode_pair(key: &[u8], value: &[u8]) -> Option<(Cid, Stored)> {
    let key_str = String::from_utf8_lossy(key);
    let cid_str = key_str.strip_prefix("/p2p/pending_dag/")?;
    let Ok(root) = cid_str.parse::<Cid>() else {
        tracing::warn!(key = %key_str, "Skipping persisted pending DAG with invalid CID key");
        return None;
    };
    match defra_core::cbor::from_slice::<Stored>(value) {
        Ok(stored) => Some((root, stored)),
        Err(error) => {
            tracing::warn!(
                root_cid = %root,
                error = %error,
                "Skipping undecodable persisted pending DAG record"
            );
            None
        }
    }
}

trait TransitionCallback<T>:
    for<'transaction> FnMut(
    &'transaction mut BasicTxn,
) -> datastore::TransactFuture<'transaction, T, std::convert::Infallible>
{
}

impl<Callback, T> TransitionCallback<T> for Callback where
    Callback: for<'transaction> FnMut(
            &'transaction mut BasicTxn,
        ) -> datastore::TransactFuture<
            'transaction,
            T,
            std::convert::Infallible,
        > + ?Sized
{
}
