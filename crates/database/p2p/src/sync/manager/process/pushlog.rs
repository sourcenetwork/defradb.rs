//! PushLog processing and block storage.
//!
//! A new head takes an entry in the bounded in-memory pending map and a
//! durable record. When the map has no place for it and a durable store is
//! installed, it takes the durable record alone and is acked; the resync sweep
//! brings it into the map once an entry frees or a root that spent its
//! dispatches gives one up. Each peer holds at most its share of the durable
//! records (`max_persisted_pending_per_peer`), counted by the store in the
//! registration's own transaction: a head that would take its peer past it is
//! nacked, as is one the full durable store has no slot for, so the sender
//! keeps its marker. Without a store the map is the only tier.
//!
//! When neither tier has a place, a push is acked only when it costs no new slot: a
//! root already registered or persisted, a scope head that refreshes the
//! current root or links it as a parent (which it evicts), and a descendant a
//! registered root awaits. Everything else is nacked so the
//! sender retries. Descendants are not exempt as a class: anything that fails
//! DAG-CBOR decode is reported `Descendant` by `announced_block_kind`, so a
//! blanket exemption would admit unbounded CID-valid garbage past the cap
//! into verification and storage. Pinned by
//! `at_global_cap_a_cid_valid_malformed_block_is_shed`,
//! `at_global_cap_an_unawaited_descendant_is_shed`, and
//! `pending_capacity_sheds_unrelated_blocks_but_accepts_missing_dependency`.

use crate::rt::mpsc::error::TrySendError;
use rapidhash::{HashSetExt, RapidHashSet};
use web_time::Instant;

use cid::Cid;

use blockstore::{verify_replication_block_cid, Blockstore};

use crate::error::{Error, Result};
use crate::message::PushLogBroadcast;
use crate::model_trace::Outcome;
use crate::sync::manager::events::SyncEvent;
use crate::sync::manager::links::{
    extract_ipld_links, find_all_missing_links, frontier_or_unknown,
};
use crate::sync::manager::pending::PendingDag;
use crate::sync::pending_store::{Admission, PersistedPendingDag, Registration};
use crate::ExplicitReplayAuthorization;

use super::SyncManager;

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum AnnouncedBlockKind {
    Head { priority: u64, parents: Vec<Cid> },
    Descendant,
}

impl AnnouncedBlockKind {
    fn priority(&self) -> Option<u64> {
        match self {
            Self::Head { priority, .. } => Some(*priority),
            Self::Descendant => None,
        }
    }

    fn parents(&self) -> &[Cid] {
        match self {
            Self::Head { parents, .. } => parents,
            Self::Descendant => &[],
        }
    }
}

/// What processing a pushed block left for its ack guard.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Processed {
    /// Whatever it left shows in the in-memory map, the view or the
    /// blockstore.
    Shown,
    /// The store committed a durable record for a head with no in-memory
    /// entry. The view learns of a commit in commit-receipt order, so a hook
    /// of an earlier commit on the same store can keep the record out of it
    /// until after the reply.
    DurablyRegistered,
}

pub(super) fn announced_block_kind(bytes: &[u8]) -> AnnouncedBlockKind {
    let Ok(block) = defra_core::Block::from_dag_cbor(bytes) else {
        return AnnouncedBlockKind::Descendant;
    };
    match &block.delta {
        defra_core::CrdtDelta::Composite(_) | defra_core::CrdtDelta::Collection(_) => {
            AnnouncedBlockKind::Head {
                priority: block.delta.priority(),
                parents: block.heads.unwrap_or_default(),
            }
        }
        _ => AnnouncedBlockKind::Descendant,
    }
}

/// How the receiver decided a pushed head: the outcome its reply carries,
/// the older roots of the sender scope it retired, and when the decision
/// took effect.
pub(super) struct Admitted {
    outcome: Outcome,
    superseded: Vec<Cid>,
    at: u64,
}

/// A head decided now, retiring `superseded`.
fn admitted(outcome: Outcome, superseded: Vec<Cid>) -> Option<Admitted> {
    Some(Admitted {
        outcome,
        superseded,
        at: crate::model_trace::now(),
    })
}

/// Records the one decision a push ends with, once its reply is final: the
/// head's outcome, or a nack. A block that carries no head records nothing.
fn trace_admit(
    msg: &PushLogBroadcast,
    sender_peer: Option<&str>,
    cid: &Cid,
    decided: std::result::Result<Option<&Admitted>, &Error>,
) {
    if !crate::model_trace::ENABLED {
        return;
    }
    let (outcome, superseded, at) = match decided {
        Ok(Some(decision)) => (decision.outcome, &decision.superseded[..], decision.at),
        Ok(None) => return,
        Err(_) => (Outcome::Nacked, &[][..], crate::model_trace::now()),
    };
    crate::model_trace::emit_at(
        at,
        crate::model_trace::Event::Admit {
            doc: &msg.doc_id,
            sender: sender_peer,
            head: cid.to_string(),
            outcome,
            superseded: superseded.iter().map(ToString::to_string).collect(),
        },
    );
}

impl SyncManager {
    /// The handler holds its lane slot and the CID guard, so it never waits
    /// for room in the merge loop's channel: a full channel drops the report.
    fn emit_sync_error(&self, cid: &Cid, error: &Error) -> Result<()> {
        match self.event_tx.try_send(SyncEvent::SyncError {
            cid: *cid,
            error: error.to_string(),
        }) {
            Ok(()) => Ok(()),
            Err(TrySendError::Full(_)) => {
                tracing::debug!(?cid, %error, "Merge loop channel full; SyncError not reported");
                Ok(())
            }
            Err(TrySendError::Closed(_)) => {
                tracing::warn!(?cid, "Failed to send SyncError event - receiver dropped");
                Err(Error::ChannelSend)
            }
        }
    }

    /// Process an incoming PushLog broadcast.
    ///
    /// This is the main entry point for handling sync messages from the network.
    ///
    /// # Flow
    ///
    /// 1. Parse CID from the message
    /// 2. Claim one CID owner, or join the owner's processing: a duplicate
    ///    waits for it (bounded), then acks a durable block or processes its
    ///    own copy under the guard (`join.rs`)
    /// 3. Check if already merged
    /// 4. Store block in blockstore (marked as unmerged)
    /// 5. Durably register the root for the receiver retry clock, which emits
    ///    merge work once the full reachable DAG is locally present
    ///
    /// # Go Compatibility
    ///
    /// This matches Go's `processPushlogRequest()` in `p2p.go:446-530`,
    /// except the actual CRDT merge is delegated to the database layer.
    pub async fn process_pushlog(
        &self,
        msg: &PushLogBroadcast,
        sender_peer: Option<&str>,
        is_explicit_replicator: bool,
        explicit_replay_authorization: Option<ExplicitReplayAuthorization>,
    ) -> Result<()> {
        let recovery_provider_evidenced =
            is_explicit_replicator || explicit_replay_authorization.is_some();
        self.process_pushlog_with_provider_evidence(
            msg,
            sender_peer,
            is_explicit_replicator,
            explicit_replay_authorization,
            recovery_provider_evidenced,
        )
        .await
    }

    /// Process a hint delivered directly by its authenticated transport peer.
    /// Direct delivery is the protocol evidence that this peer owns the rooted
    /// CAR authority promised by the hint; relayed gossip must use
    /// [`Self::process_pushlog`] unless its signed origin is also the immediate
    /// transport peer.
    pub(crate) async fn process_pushlog_from_dag_provider(
        &self,
        msg: &PushLogBroadcast,
        sender_peer: Option<&str>,
        is_explicit_replicator: bool,
        explicit_replay_authorization: Option<ExplicitReplayAuthorization>,
    ) -> Result<()> {
        self.process_pushlog_with_provider_evidence(
            msg,
            sender_peer,
            is_explicit_replicator,
            explicit_replay_authorization,
            true,
        )
        .await
    }

    async fn process_pushlog_with_provider_evidence(
        &self,
        msg: &PushLogBroadcast,
        sender_peer: Option<&str>,
        is_explicit_replicator: bool,
        explicit_replay_authorization: Option<ExplicitReplayAuthorization>,
        recovery_provider_evidenced: bool,
    ) -> Result<()> {
        // Parse CID from message
        let cid = Cid::try_from(msg.cid.as_ref())
            .map_err(|e| Error::InvalidCid(format!("Failed to parse CID: {}", e)))?;
        tracing::debug!(
            cid = %cid,
            doc_id = %msg.doc_id,
            collection_id = %msg.collection_id,
            block_len = msg.block.len(),
            "Processing pushlog"
        );

        let _guard = match self.process_queue.try_acquire_nowait(&cid) {
            Some(guard) => guard,
            None => match self
                .join_in_flight(&cid, sender_peer, explicit_replay_authorization.is_some())
                .await
            {
                Ok(Some(guard)) => guard,
                Ok(None) => {
                    if crate::model_trace::ENABLED {
                        let joined = admitted(self.joined_outcome(&cid), Vec::new());
                        trace_admit(msg, sender_peer, &cid, Ok(joined.as_ref()));
                    }
                    return Ok(());
                }
                Err(error) => {
                    trace_admit(msg, sender_peer, &cid, Err(&error));
                    return Err(error);
                }
            },
        };

        let decided = match self
            .process_block_inner(
                &cid,
                msg,
                sender_peer,
                is_explicit_replicator,
                explicit_replay_authorization,
                recovery_provider_evidenced,
            )
            .await
        {
            Ok((processed, decision)) => self
                .assert_pushlog_left_durable_state(&cid, msg, sender_peer, processed)
                .await
                .map(|()| decision),
            Err(error) => Err(error),
        };
        trace_admit(msg, sender_peer, &cid, decided.as_ref().map(Option::as_ref));
        decided.map(drop)
    }

    /// How a push that joined another one's processing is decided: the
    /// head is registered by then, or merged.
    fn joined_outcome(&self, cid: &Cid) -> Outcome {
        if self.is_pending_dag_owned(cid) {
            Outcome::Covered
        } else {
            Outcome::Merged
        }
    }

    /// Hold the ack contract for a block that carries a document head: success
    /// means it is merged or registered as pending (in memory, or by its
    /// durable record alone: one the view shows, or the one the store
    /// committed for this push, which the view may not show yet). A head that
    /// retired another linked it as a parent, so the retired head stays
    /// reachable from a registration; no head is acked on the strength of
    /// another's. The sender stops retrying on success, and only those states
    /// leave something on this side to finish the work, so acking without one
    /// loses the update for good, silently, because nothing failed.
    ///
    /// A block that carries no head is exempt. A peer may push a field or a
    /// signature on its own, and storing it for a later root to use is the
    /// whole of what it needs; it becomes a head through the composite that
    /// links it.
    ///
    /// Reported as retryable rather than swallowed: the sender re-pushes, and
    /// the error names a receiver-side fault rather than a peer's.
    async fn assert_pushlog_left_durable_state(
        &self,
        cid: &Cid,
        msg: &PushLogBroadcast,
        sender_peer: Option<&str>,
        processed: Processed,
    ) -> Result<()> {
        if announced_block_kind(&msg.block) == AnnouncedBlockKind::Descendant {
            return Ok(());
        }
        if processed == Processed::DurablyRegistered || self.is_pending_dag_owned(cid) {
            return Ok(());
        }
        let merged = self
            .blockstore
            .is_merged(cid)
            .await
            .map_err(Error::from_blockstore)?;
        if merged {
            return Ok(());
        }

        tracing::error!(
            cid = %cid,
            doc_id = %msg.doc_id,
            collection_id = %msg.collection_id,
            source_peer = ?sender_peer,
            "PushLog processing reported success but left the block neither \
             merged nor pending; nacking so the sender retries"
        );
        Err(Error::PushLogNotDurable {
            cid: cid.to_string(),
        })
    }

    /// Inner block processing logic.
    pub(super) async fn process_block_inner(
        &self,
        cid: &Cid,
        msg: &PushLogBroadcast,
        sender_peer: Option<&str>,
        is_explicit_replicator: bool,
        explicit_replay_authorization: Option<ExplicitReplayAuthorization>,
        recovery_provider_evidenced: bool,
    ) -> Result<(Processed, Option<Admitted>)> {
        // Check if already merged
        match self
            .blockstore
            .is_merged(cid)
            .await
            .map_err(Error::from_blockstore)
        {
            Ok(true) => {
                self.diagnostics.record_already_merged_fast_path();
                tracing::debug!(cid = %cid, doc_id = %msg.doc_id, "Block already merged, skipping");
                return Ok((Processed::Shown, admitted(Outcome::Merged, Vec::new())));
            }
            Ok(false) => {
                // Not merged, continue processing
            }
            Err(e) => {
                self.emit_sync_error(cid, &e)?;
                return Err(e);
            }
        }

        let announced_block_kind = announced_block_kind(&msg.block);
        let head_priority = announced_block_kind.priority();
        // Refusing a reserved priority needs neither capacity bookkeeping
        // nor a content hash. No bytes are accepted on this path.
        if head_priority == Some(u64::MAX) {
            tracing::debug!(claimed_cid = %cid, "Refused pushed head with reserved priority");
            return Err(Error::UnadvanceablePriority);
        }
        // An already owned head, one taking over its scope's slot, or one
        // that fits in the durable store alone need not compete for a new
        // resident slot. For other pushes at capacity, either the resident
        // window or a stored DAG must name the block as a dependency.
        let cheap = self.can_process_pushlog(cid)
            || self.persisted.contains(cid)
            || self.scope_head_is_refresh_or_newer(
                *cid,
                announced_block_kind.parents(),
                sender_peer,
                &msg.collection_id,
                &msg.doc_id,
                head_priority,
            )
            || (announced_block_kind != AnnouncedBlockKind::Descendant
                && self.admits_durable_only(
                    *cid,
                    announced_block_kind.parents(),
                    sender_peer,
                    &msg.collection_id,
                    &msg.doc_id,
                    head_priority,
                ));
        // Verify identity before doing any fallback DAG walk or storing bytes.
        if let Err(e) = verify_replication_block_cid(cid, &msg.block) {
            let p2p_err = crate::error::blockstore_verify_to_p2p(e, cid);
            tracing::warn!(
                cid = %cid,
                error = %p2p_err,
                "PushLog block failed CID verification, discarding"
            );
            return Err(p2p_err);
        }

        // An unrelated unreadable root must not veto a retained head's
        // registration attempt. Only the store can confirm its paid slot.
        // A confirmed waiter still follows the live path below.
        let retained = if cheap {
            false
        } else {
            let probe = self.awaits_block(cid, &msg.collection_id).await;
            let evidence = if matches!(probe, Ok(false) | Err(Error::PendingDagLookupInconclusive))
                && announced_block_kind != AnnouncedBlockKind::Descendant
            {
                self.has_quarantine_evidence(cid).await
            } else {
                Ok(false)
            };
            match (probe, evidence) {
                (Ok(true), _) => false,
                (Ok(false) | Err(Error::PendingDagLookupInconclusive), Ok(true)) => true,
                // Only this error reaches durable gossip deferral. A failed
                // evidence read must not replace the inconclusive probe.
                (Err(Error::PendingDagLookupInconclusive), _) => {
                    self.diagnostics.record_pending_dag_lookup_inconclusive();
                    tracing::debug!(%cid, collection_id = %msg.collection_id, "Deferring inconclusive pending DAG lookup");
                    return Err(Error::PendingDagLookupInconclusive);
                }
                (Err(error), _) | (Ok(false), Err(error)) => return Err(error),
                (Ok(false), Ok(false)) => {
                    self.diagnostics.record_pending_dag_capacity_shed();
                    tracing::warn!(
                        cid = %cid,
                        doc_id = %msg.doc_id,
                        collection_id = %msg.collection_id,
                        source_peer = ?sender_peer,
                        max = self.max_pending_dags,
                        "Pending DAGs at capacity, shedding unawaited PushLog"
                    );
                    return Err(Error::PendingDagCapacity {
                        max: self.max_pending_dags,
                    });
                }
            }
        };

        // Store the block (marked as unmerged in P2P mode)
        if let Err(e) = self
            .blockstore
            .put(cid, &msg.block)
            .await
            .map_err(Error::from_blockstore)
        {
            self.emit_sync_error(cid, &e)?;
            return Err(e);
        }

        tracing::debug!(
            ?cid,
            doc_id = %msg.doc_id,
            collection_id = %msg.collection_id,
            "Block stored, checking DAG for missing links"
        );

        // Rolling old Rust senders may still announce dependency blocks before
        // the composite/collection head. Keep those bytes as useful CAR
        // descendants, and advance any root already waiting on them, but never
        // admit or merge them as standalone document heads (#1450). The later
        // head hint remains the sole durable receiver obligation.
        if announced_block_kind == AnnouncedBlockKind::Descendant {
            tracing::debug!(
                cid = %cid,
                doc_id = %msg.doc_id,
                collection_id = %msg.collection_id,
                "Stored legacy dependency PushLog without treating it as a head"
            );
            self.retry_pending_dags_waiting_on(cid).await?;
            return Ok((Processed::Shown, None));
        }

        // Check for missing linked blocks at every depth of the reachable DAG.
        // A single-level check can incorrectly declare Collection -> Composite
        // roots complete while nested field blocks are still missing locally.
        // Only the pushed block failing to parse refuses the push. A local
        // fault reading or parsing a stored descendant leaves the frontier
        // unknown: the head registers with frontier `[root]` and is acked, and
        // the receiver clock walks it again.
        if let Err(e) = extract_ipld_links(&msg.block) {
            self.emit_sync_error(cid, &e)?;
            return Err(e);
        }
        let walk = find_all_missing_links(
            self.blockstore.inner().as_ref(),
            &msg.block,
            &self.diagnostics,
        )
        .await;
        // A failed walk says nothing about the whole frontier: the root stays
        // eligible for a link it could not enumerate.
        let omitted_links = walk.is_err();
        let missing = frontier_or_unknown(*cid, walk, &self.diagnostics);
        if missing.is_empty() {
            tracing::debug!(
                ?cid,
                doc_id = %msg.doc_id,
                collection_id = %msg.collection_id,
                "DAG arrived complete; registering durable merge obligation"
            );
        } else {
            tracing::debug!(
                ?cid,
                missing_count = missing.len(),
                doc_id = %msg.doc_id,
                collection_id = %msg.collection_id,
                "DAG has missing links, requesting block-sync fetch"
            );
        }

        let (processed, retired, registered_at) = {
            // Every unmerged success-acked head, including a complete-at-arrival
            // DAG, enters the same durable receiver clock. The clock emits the
            // merge work and keeps the registration until merge or quarantine
            // reaches a durable terminal disposition.
            //
            // The root may have completed through another arrival after the
            // initial is_merged check. A merge that marks it after this check
            // and before the registration below commits finds no record to
            // discharge, so the registration looks again once it committed.
            if self.is_merged(cid).await? {
                self.discharge_merged(cid).await;
                tracing::debug!(
                    cid = %cid,
                    doc_id = %msg.doc_id,
                    collection_id = %msg.collection_id,
                    "Head merged while awaiting durable pending registration"
                );
                return Ok((Processed::Shown, admitted(Outcome::Merged, Vec::new())));
            }

            // A root already owned by the receiver is idempotently covered by
            // that durable registration. Do not let a relay or another
            // collection-authorized peer replace its recovery provider, reset
            // its backoff, or rewrite its authorization metadata merely by
            // replaying the same signed head bytes. A local continuation owns
            // nothing for a sender: the push registers the root itself below,
            // replacing that entry, before it is acknowledged.
            if let Some(existing) = self.pending_dag_snapshot(cid).filter(|dag| {
                dag.origin != crate::sync::manager::pending::PendingOrigin::LocalContinuation
            }) {
                let covered = admitted(Outcome::Covered, Vec::new());
                return self
                    .extend_registered_root(
                        cid,
                        existing,
                        sender_peer,
                        explicit_replay_authorization,
                        recovery_provider_evidenced,
                    )
                    .await
                    .map(|()| (Processed::Shown, covered));
            }
            if self.persisted.contains(cid) {
                tracing::debug!(
                    cid = %cid,
                    announced_source_peer = ?sender_peer,
                    "Incoming root is durably receiver-owned; retaining its recovery provider"
                );
                return Ok((Processed::Shown, admitted(Outcome::Covered, Vec::new())));
            }

            // Even a peer at its own share can re-push a root paid for
            // by another peer without taking a new share. If the
            // evidence expires, the store charges a fresh admission or refuses.
            if !retained
                && self.pending_store().is_some()
                && !self.durable_share_admits(
                    *cid,
                    announced_block_kind.parents(),
                    sender_peer,
                    &msg.collection_id,
                    &msg.doc_id,
                    head_priority,
                )
                && !self.has_quarantine_evidence(cid).await?
            {
                let max = self.max_persisted_pending_per_peer();
                self.diagnostics.record_pending_dag_capacity_shed();
                tracing::warn!(
                    cid = %cid,
                    doc_id = %msg.doc_id,
                    collection_id = %msg.collection_id,
                    source_peer = ?sender_peer,
                    max_persisted_per_peer = max,
                    "Pending DAGs at capacity, rejecting PushLog DAG registration"
                );
                return Err(Error::PendingDagCapacity { max });
            }

            // Track this DAG as pending (enforces TTL eviction, capacity, and
            // the retirement of the scope's current head when this one links it).
            // With a durable store, a head the map has no place for is
            // registered on its record alone (`resident` false).
            let inserted_at = Instant::now();
            let (superseded, resident) = {
                use super::pending_dag::PendingDagAdmission;
                let admission = self.try_insert_pending_dag(
                    *cid,
                    announced_block_kind.parents(),
                    PendingDag {
                        doc_id: msg.doc_id.clone(),
                        collection_id: msg.collection_id.clone(),
                        head_priority,
                        creator: msg.creator.clone(),
                        missing: missing.iter().cloned().collect(),
                        omitted_links,
                        source_peer: sender_peer.map(str::to_owned),
                        alternate_providers: Vec::new(),
                        is_explicit_replicator,
                        explicit_replay_authorization: explicit_replay_authorization.clone(),
                        is_recovery_registered: false,
                        inserted_at,
                        attempts: 0,
                        fetch_failures: 0,
                        last_fetch_error: None,
                        next_retry_at: crate::rt::time::Instant::now(),
                        key_arrival_pending: false,
                        dispatches: 0,
                        incomplete_attempts: 0,
                        merge_continuation: false,
                        storage_blocker: None,
                        origin: crate::sync::manager::pending::PendingOrigin::Push,
                        estimates: crate::sync::arbitration::RootEstimates::default(),
                    },
                );
                // Report the limit that actually tripped so the nack and its
                // WARN log agree (the global cap vs the smaller per-peer quota).
                let rejected_max = match &admission {
                    PendingDagAdmission::Admitted { .. } => None,
                    PendingDagAdmission::GlobalCapacity => Some(self.max_pending_dags),
                    PendingDagAdmission::PeerQuota { max_per_peer } => Some(*max_per_peer),
                };
                if let Some(max) = rejected_max.filter(|_| self.pending_store().is_none()) {
                    self.diagnostics.record_pending_dag_capacity_shed();
                    // The block is stored but its DAG completion is not
                    // tracked. This must surface as an error: a success reply
                    // deletes the pusher's retry record, silently losing the
                    // document. The reply seams map this typed error to the
                    // at-capacity nack so the pusher retains and retries it.
                    tracing::warn!(
                        cid = %cid,
                        doc_id = %msg.doc_id,
                        collection_id = %msg.collection_id,
                        source_peer = ?sender_peer,
                        missing_count = missing.len(),
                        max,
                        max_per_peer = self.max_pending_dags_per_peer(),
                        "Pending DAGs at capacity, rejecting PushLog DAG registration"
                    );
                    return Err(Error::PendingDagCapacity { max });
                }
                match admission {
                    PendingDagAdmission::Admitted { superseded } => (*superseded, true),
                    PendingDagAdmission::GlobalCapacity | PendingDagAdmission::PeerQuota { .. } => {
                        tracing::debug!(
                            cid = %cid,
                            doc_id = %msg.doc_id,
                            source_peer = ?sender_peer,
                            max = ?rejected_max,
                            "Pending DAG map has no place; registering the head on its durable record alone"
                        );
                        (None, false)
                    }
                }
            };

            // Persist the registration before the caller acks success: the
            // ack destroys the pusher's retry record, so an unpersisted
            // registration must fail closed as an error reply instead
            // (#1099; proofs/tla/PendingDagRestart.tla INV_AckBacked).
            // Durable records outlive the map across a restart, so they carry
            // their own larger cap; at the cap the obligation is refused
            // (backpressure nack) while the pusher still owns retry state.
            // The cap, the retirement of the sender scope's durable current
            // head when this one links it, and the record are one engine
            // transaction.
            let mut retired: Vec<Cid> = Vec::new();
            if crate::model_trace::ENABLED {
                retired.extend(superseded.iter().map(|(root, _)| *root));
            }
            if let Some(store) = self.pending_store() {
                let durable_cap = self.persisted_pending_capacity();
                let record = PersistedPendingDag {
                    doc_id: msg.doc_id.clone(),
                    collection_id: msg.collection_id.clone(),
                    head_priority,
                    creator: msg.creator.clone(),
                    source_peer: sender_peer.map(str::to_owned),
                    alternate_providers: Vec::new(),
                    is_explicit_replicator,
                    explicit_replay_authorization: explicit_replay_authorization
                        .as_ref()
                        .map(Into::into),
                };
                let peer_share = self.max_persisted_pending_per_peer();
                let registration = Registration {
                    root: *cid,
                    parents: announced_block_kind.parents(),
                    record: &record,
                    capacity: Some(durable_cap),
                    peer_capacity: peer_share,
                };
                let refusal = match store.register(registration, &self.persisted).await {
                    Ok(Admission::Registered { retired: durable }) => {
                        if crate::model_trace::ENABLED {
                            retired.extend(durable.filter(|root| !retired.contains(root)));
                        }
                        None
                    }
                    Ok(Admission::AtCapacity) => {
                        self.diagnostics.record_pending_dag_capacity_shed();
                        tracing::warn!(
                            cid = %cid,
                            doc_id = %msg.doc_id,
                            durable_cap,
                            "Durable pending DAG registrations at capacity, rejecting PushLog DAG registration"
                        );
                        Some(Error::PendingDagCapacity { max: durable_cap })
                    }
                    Ok(Admission::AtPeerCapacity) => {
                        self.diagnostics.record_pending_dag_capacity_shed();
                        tracing::warn!(
                            cid = %cid,
                            doc_id = %msg.doc_id,
                            source_peer = ?sender_peer,
                            max_persisted_per_peer = peer_share,
                            "Peer holds its share of the durable pending DAG registrations, rejecting PushLog DAG registration"
                        );
                        Some(Error::PendingDagCapacity { max: peer_share })
                    }
                    Err(error) => {
                        tracing::warn!(
                            cid = %cid,
                            doc_id = %msg.doc_id,
                            error = %error,
                            "Failed to persist pending DAG registration; nacking push"
                        );
                        Some(Error::Storage(format!(
                            "failed to persist pending DAG registration: {error}"
                        )))
                    }
                };
                if let Some(error) = refusal {
                    if !resident {
                        return Err(error);
                    }
                    // Undo only what is still this registration's: its entry,
                    // unless another replaced it, and the head it retired, if
                    // that head kept its durable record and has no entry.
                    // `insert` never makes an older head current, so the scope
                    // head does not move back.
                    self.pending_dags.update(|pending| {
                        if pending
                            .get(cid)
                            .is_some_and(|dag| dag.inserted_at == inserted_at)
                        {
                            pending.remove(cid);
                        }
                        if let Some((old_root, old_dag)) = superseded.clone() {
                            if !pending.contains_key(&old_root)
                                && self.persisted.contains(&old_root)
                            {
                                pending.insert(old_root, old_dag);
                            }
                        }
                    });
                    return Err(error);
                }
                self.diagnostics
                    .observe_persisted_pending_dag_depth(self.persisted.len());
                self.diagnostics.record_pending_dag_registered();
                tracing::debug!(
                    target: "p2p::sync::restart_recovery",
                    cid = %cid,
                    doc_id = %msg.doc_id,
                    "Persisted pending DAG registration"
                );
                if matches!(self.is_merged(cid).await, Ok(true)) {
                    self.discharge_merged(cid).await;
                    return Ok((Processed::Shown, admitted(Outcome::Merged, retired)));
                }
            }
            let registered_at = crate::model_trace::now();
            if resident {
                self.mark_pending_dag_recovery_registered(cid, inserted_at);
            }

            // Registration ends after the durable obligation is made due.
            // The #1123 per-root clock is the sole fetch dispatcher: waiting
            // here to enqueue a DagNeedsFetch event retains the transport
            // reply behind merge/fetch work. A successful reply is already
            // honest because the durable record, not an in-flight fetch task,
            // owns completion from this point. A root on its record alone
            // waits for the resync sweep to give it an entry.
            tracing::debug!(
                cid = %cid,
                doc_id = %msg.doc_id,
                collection_id = %msg.collection_id,
                resident,
                "Pending DAG durably registered and left due for receiver clock"
            );
            let processed = if resident {
                Processed::Shown
            } else {
                Processed::DurablyRegistered
            };
            (processed, retired, registered_at)
        };

        // This head can also be a missing descendant of another registered
        // root. Advance that root's frontier after this head's own durable
        // obligation is safely installed.
        let completed_roots = self.retry_pending_dags_waiting_on(cid).await?;
        if !completed_roots.is_empty() {
            tracing::info!(
                received_cid = %cid,
                completed_count = completed_roots.len(),
                completed_roots = ?completed_roots,
                "PushLog head completed other pending DAGs"
            );
        }

        Ok((
            processed,
            Some(Admitted {
                outcome: Outcome::Registered,
                superseded: retired,
                at: registered_at,
            }),
        ))
    }

    /// A root this receiver owns, announced again: it keeps its provider and
    /// backoff, and gains an authenticated alternate provider or a stronger
    /// explicit-replay authorization, durably before the ack.
    async fn extend_registered_root(
        &self,
        cid: &Cid,
        mut existing: PendingDag,
        sender_peer: Option<&str>,
        explicit_replay_authorization: Option<ExplicitReplayAuthorization>,
        recovery_provider_evidenced: bool,
    ) -> Result<()> {
        // A stronger explicit-replay authorization may arrive through the
        // same authenticated provider after an ordinary hint. Keep the
        // provider/backoff owner, but durably upgrade the merge
        // authorization before acknowledging that replay.
        let same_provider = existing.source_peer.as_deref() == sender_peer;
        let upgrades_authorization = same_provider
            && explicit_replay_authorization.is_some()
            && (existing.explicit_replay_authorization != explicit_replay_authorization
                || !existing.is_explicit_replicator);
        // Exact-root equality alone is not availability evidence: a gossip
        // relay may hold only the envelope head. Admit a new durable provider
        // only through authenticated direct PushLog delivery (including
        // configured or signed two-stream replicators). Honest downstream
        // fanout crosses this seam only after the sender has merged the
        // complete DAG.
        let new_alternate = sender_peer.filter(|provider| {
            recovery_provider_evidenced
                && existing.source_peer.as_deref() != Some(*provider)
                && !existing
                    .alternate_providers
                    .iter()
                    .any(|candidate| candidate == *provider)
                && existing.alternate_providers.len()
                    < crate::sync::pending_store::MAX_PENDING_DAG_ALTERNATE_PROVIDERS
        });
        if !upgrades_authorization && new_alternate.is_none() {
            tracing::debug!(
                cid = %cid,
                doc_id = %existing.doc_id,
                collection_id = %existing.collection_id,
                announced_source_peer = ?sender_peer,
                "Incoming root is already receiver-owned; retaining its recovery provider"
            );
            return Ok(());
        }
        if let Some(provider) = new_alternate {
            existing.alternate_providers.push(provider.to_owned());
            existing.alternate_providers.sort_unstable();
            existing.alternate_providers.dedup();
        }
        if upgrades_authorization {
            existing.is_explicit_replicator = true;
            existing.explicit_replay_authorization = explicit_replay_authorization.clone();
        }
        if let Some(store) = self.pending_store() {
            let record = PersistedPendingDag {
                doc_id: existing.doc_id.clone(),
                collection_id: existing.collection_id.clone(),
                head_priority: existing.head_priority,
                creator: existing.creator.clone(),
                source_peer: existing.source_peer.clone(),
                alternate_providers: existing.alternate_providers.clone(),
                is_explicit_replicator: existing.is_explicit_replicator,
                explicit_replay_authorization: existing
                    .explicit_replay_authorization
                    .as_ref()
                    .map(Into::into),
            };
            let capacity = self.persisted_pending_capacity();
            let peer_capacity = self.max_persisted_pending_per_peer();
            let registration = Registration {
                root: *cid,
                parents: &[],
                record: &record,
                capacity: Some(capacity),
                peer_capacity,
            };
            match store.register(registration, &self.persisted).await? {
                Admission::AtCapacity => return Err(Error::PendingDagCapacity { max: capacity }),
                Admission::AtPeerCapacity => {
                    return Err(Error::PendingDagCapacity { max: peer_capacity })
                }
                Admission::Registered { .. } => {}
            }
        }
        self.pending_dags.update(|pending| {
            if let Some(current) = pending.get_mut(cid) {
                current.alternate_providers = existing.alternate_providers.clone();
                if upgrades_authorization {
                    current.is_explicit_replicator = true;
                    current.explicit_replay_authorization = explicit_replay_authorization.clone();
                }
            }
        });
        tracing::debug!(
            cid = %cid,
            source_peer = ?sender_peer,
            alternate_count = existing.alternate_providers.len(),
            authorization_upgraded = upgrades_authorization,
            "Extended receiver-owned root recovery without replacing its provider"
        );
        Ok(())
    }

    /// Get connected providers with positive evidence for at least one of the
    /// requested CIDs. Merely being connected or having announced the root is
    /// not evidence that a peer can serve linked descendants (#1512).
    pub(crate) fn get_providers_for_cids(&self, cids: &[Cid]) -> Vec<String> {
        let mut providers = RapidHashSet::new();

        // Add peers known to have any of the CIDs
        for cid in cids {
            for peer in self.peer_state.peers_with_cid(cid) {
                providers.insert(peer);
            }
        }

        providers.into_iter().collect()
    }
}

#[cfg(test)]
pub(super) mod tests {
    use super::*;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::Arc;
    use std::time::Duration;

    use crate::rt::Notify;
    use async_trait::async_trait;
    use blockstore::DefraBlockstore;
    use bytes::Bytes;
    use defra_core::{
        Block, CollectionDeltaPayload, CompositeDeltaPayload, CrdtDelta, DAGLink, LwwDeltaPayload,
    };
    use storage::RegolithStore;

    use crate::sync::pending_store::{
        PendingDagStorage, PendingDagStore, PersistedPendingDag, PersistedQuarantinedDag,
        PersistedView,
    };
    use crate::sync::{PeerStateTracker, SyncConfig};

    /// Holds each registration until the test releases it. One built with
    /// `refusing` holds and then refuses only that root's registration.
    pub(crate) struct BlockingPendingDagStore {
        inner: PendingDagStore,
        refused: Option<Cid>,
        /// When true, the refused root's first registration fails and the
        /// next passes through, modeling a transient storage failure.
        fail_once: bool,
        failed: AtomicBool,
        /// When true, every registration waits for `register_release`,
        /// whatever root it names.
        block_all: bool,
        pub(crate) register_entered: Notify,
        pub(crate) register_release: Notify,
    }

    impl BlockingPendingDagStore {
        pub(crate) fn new(store: Arc<RegolithStore>) -> Self {
            Self {
                inner: PendingDagStore::new(store),
                refused: None,
                fail_once: false,
                failed: AtomicBool::new(false),
                block_all: false,
                register_entered: Notify::new(),
                register_release: Notify::new(),
            }
        }

        /// Holds every registration until the test releases it, so a caller
        /// can prove it returned without waiting for replay storage.
        pub(crate) fn blocking_all(store: Arc<RegolithStore>) -> Self {
            Self {
                block_all: true,
                ..Self::new(store)
            }
        }

        fn refusing(store: Arc<RegolithStore>, root: Cid) -> Self {
            Self {
                refused: Some(root),
                ..Self::new(store)
            }
        }

        /// Holds and refuses the root's first registration, then lets later
        /// registrations through.
        pub(crate) fn refusing_once(store: Arc<RegolithStore>, root: Cid) -> Self {
            Self {
                refused: Some(root),
                fail_once: true,
                ..Self::new(store)
            }
        }
    }

    #[cfg_attr(not(target_arch = "wasm32"), async_trait)]
    #[cfg_attr(target_arch = "wasm32", async_trait(?Send))]
    impl PendingDagStorage for BlockingPendingDagStore {
        async fn register(
            &self,
            registration: Registration<'_>,
            view: &Arc<PersistedView>,
        ) -> Result<Admission> {
            if self.refused.is_some_and(|root| root == registration.root)
                && self.fail_once
                && self.failed.load(Ordering::SeqCst)
            {
                return self.inner.register(registration, view).await;
            }
            if !self.block_all && self.refused.is_some_and(|root| root != registration.root) {
                return self.inner.register(registration, view).await;
            }
            self.register_entered.notify_one();
            self.register_release.notified().await;
            if self.refused.is_some() {
                if self.fail_once {
                    self.failed.store(true, Ordering::SeqCst);
                }
                return Err(Error::Storage("registration refused".to_string()));
            }
            self.inner.register(registration, view).await
        }

        async fn remove(&self, root_cid: &Cid, view: &Arc<PersistedView>) -> Result<bool> {
            self.inner.remove(root_cid, view).await
        }

        async fn quarantine(
            &self,
            root_cid: &Cid,
            entry: &PersistedQuarantinedDag,
            view: &Arc<PersistedView>,
        ) -> Result<bool> {
            self.inner.quarantine(root_cid, entry, view).await
        }

        async fn sweep(
            &self,
            view: &Arc<PersistedView>,
        ) -> Result<Vec<(Cid, PersistedPendingDag)>> {
            self.inner.sweep(view).await
        }

        async fn put(&self, root_cid: &Cid, record: &PersistedPendingDag) -> Result<()> {
            self.inner.put(root_cid, record).await
        }

        async fn load_all(&self) -> Result<Vec<(Cid, PersistedPendingDag)>> {
            self.inner.load_all().await
        }

        async fn expire_quarantined(
            &self,
            now_unix_secs: u64,
            view: &Arc<PersistedView>,
        ) -> Result<usize> {
            self.inner.expire_quarantined(now_unix_secs, view).await
        }

        async fn is_quarantined(&self, root_cid: &Cid) -> Result<bool> {
            self.inner.is_quarantined(root_cid).await
        }

        async fn restorable(&self, root_cid: &Cid) -> Result<Option<PersistedPendingDag>> {
            self.inner.restorable(root_cid).await
        }

        async fn upgrade_head_priority(
            &self,
            root_cid: &Cid,
            head_priority: u64,
            view: &Arc<PersistedView>,
        ) -> Result<bool> {
            self.inner
                .upgrade_head_priority(root_cid, head_priority, view)
                .await
        }

        async fn quarantined_count(&self) -> Result<usize> {
            self.inner.quarantined_count().await
        }

        async fn load_quarantined(&self) -> Result<Vec<(Cid, PersistedQuarantinedDag)>> {
            self.inner.load_quarantined().await
        }

        async fn remove_quarantined(
            &self,
            root_cid: &Cid,
            view: &Arc<PersistedView>,
        ) -> Result<()> {
            self.inner.remove_quarantined(root_cid, view).await
        }
    }

    pub(crate) fn create_lww_block(field_name: &str) -> (Cid, Vec<u8>) {
        let block = Block::new(
            CrdtDelta::Lww(LwwDeltaPayload {
                field_name: field_name.to_string(),
                priority: 1,
                collection_version_id: "schema1".to_string(),
                data: b"value".to_vec(),
            }),
            vec![],
            vec![],
        );
        let bytes = block.to_dag_cbor().expect("encode lww block");
        let cid = block.generate_cid().expect("generate lww cid");
        (cid, bytes)
    }

    pub(crate) fn create_composite_block(
        _doc_id: &str,
        field_name: &str,
        field_cid: Cid,
    ) -> (Cid, Vec<u8>) {
        let block = Block::new(
            CrdtDelta::Composite(CompositeDeltaPayload {
                collection_version_id: "schema1".to_string(),
                priority: 1,
                status: 1,
            }),
            vec![],
            vec![DAGLink::new(field_name, field_cid)],
        );
        let bytes = block.to_dag_cbor().expect("encode composite block");
        let cid = block.generate_cid().expect("generate composite cid");
        (cid, bytes)
    }

    fn create_collection_block(
        collection_version_id: &str,
        doc_id: &str,
        composite_cid: Cid,
    ) -> (Cid, Vec<u8>) {
        let block = Block::new(
            CrdtDelta::Collection(CollectionDeltaPayload {
                collection_version_id: collection_version_id.to_string(),
                priority: 1,
            }),
            vec![],
            vec![DAGLink::new(doc_id, composite_cid)],
        );
        let bytes = block.to_dag_cbor().expect("encode collection block");
        let cid = block.generate_cid().expect("generate collection cid");
        (cid, bytes)
    }

    pub(crate) fn make_broadcast(
        doc_id: &str,
        cid: Cid,
        block: Vec<u8>,
        collection_id: &str,
    ) -> PushLogBroadcast {
        PushLogBroadcast::new(
            doc_id.to_string(),
            Bytes::from(cid.to_bytes()),
            collection_id.to_string(),
            "creator1".to_string(),
            Bytes::from(block),
        )
    }

    fn composite_with_priority(priority: u64, field_name: &str) -> (Cid, Vec<u8>) {
        let (field_cid, _) = create_lww_block(field_name);
        let block = Block::new(
            CrdtDelta::Composite(CompositeDeltaPayload {
                collection_version_id: "schema1".to_string(),
                priority,
                status: 1,
            }),
            vec![],
            vec![DAGLink::new(field_name, field_cid)],
        );
        let bytes = block.to_dag_cbor().expect("encode composite block");
        let cid = block.generate_cid().expect("generate composite cid");
        (cid, bytes)
    }

    #[nuclei::test]
    #[mantra_macros::req_test("defra.document.block_priority_reserved")]
    async fn a_reserved_priority_head_is_refused_before_storage() {
        let store = Arc::new(RegolithStore::in_memory().unwrap());
        let blockstore = Arc::new(DefraBlockstore::new(store, true));
        let peer_state = Arc::new(PeerStateTracker::new());
        let (manager, _events) = SyncManager::new(blockstore, peer_state, SyncConfig::default());
        let (root, bytes) = composite_with_priority(u64::MAX, "name");
        let msg = make_broadcast("doc123", root, bytes, "collection1");

        let result = manager
            .process_pushlog(&msg, Some("peer-1"), true, None)
            .await;

        assert!(
            matches!(result, Err(Error::UnadvanceablePriority)),
            "{result:?}"
        );
        assert!(!manager.blockstore.has(&root).await.unwrap());
        assert_eq!(manager.pending_dag_count(), 0);
    }

    #[nuclei::test]
    #[mantra_macros::req_test("defra.document.block_priority_reserved")]
    async fn a_reserved_head_does_not_evict_expired_pending_work() {
        let store = Arc::new(RegolithStore::in_memory().unwrap());
        let blockstore = Arc::new(DefraBlockstore::new(store, true));
        let peer_state = Arc::new(PeerStateTracker::new());
        let (manager, _events) = SyncManager::new(blockstore, peer_state, SyncConfig::default());
        let (old, bytes) = composite_with_priority(1, "old");
        manager
            .process_pushlog(
                &make_broadcast("doc123", old, bytes, "collection1"),
                Some("peer-1"),
                false,
                None,
            )
            .await
            .unwrap();
        // Model an unacknowledged registration already past its TTL.
        manager.pending_dags.update(|pending| {
            let dag = pending.get_mut(&old).unwrap();
            dag.is_recovery_registered = false;
            dag.inserted_at =
                web_time::Instant::now() - manager.pending_dag_ttl - Duration::from_secs(1);
        });

        let (reserved, bytes) = composite_with_priority(u64::MAX, "new");
        let result = manager
            .process_pushlog(
                &make_broadcast("doc456", reserved, bytes, "collection1"),
                Some("peer-2"),
                false,
                None,
            )
            .await;
        assert!(matches!(result, Err(Error::UnadvanceablePriority)));
        assert_eq!(manager.pending_dag_cids(), [old]);
        assert_eq!(manager.diagnostics().snapshot().pending_dag_expired, 0);

        // The same entry really is evicted by the next capacity check.
        assert!(manager.can_process_pushlog(&reserved));
        assert!(manager.pending_dag_cids().is_empty());
        assert_eq!(manager.diagnostics().snapshot().pending_dag_expired, 1);
    }

    /// A head retires its scope's current head only when it links it as a
    /// parent: fetching the new head fetches the old one, so the old one
    /// stays reachable from a registration. A newer version that does not
    /// link it retires nothing.
    #[nuclei::test]
    async fn a_head_retires_only_the_scope_head_it_links() {
        let store = Arc::new(RegolithStore::in_memory().unwrap());
        let blockstore = Arc::new(DefraBlockstore::new(store, true));
        let peer_state = Arc::new(PeerStateTracker::new());
        let (manager, _events) = SyncManager::new(blockstore, peer_state, SyncConfig::default());

        let (old_root, old_bytes) = composite_with_priority(1, "old");
        let (new_root, new_bytes) = composite_over(2, "new", vec![old_root]);
        let (unlinked_root, unlinked_bytes) = composite_with_priority(3, "unlinked");
        for (root, bytes) in [
            (old_root, old_bytes),
            (new_root, new_bytes),
            (unlinked_root, unlinked_bytes),
        ] {
            manager
                .process_pushlog(
                    &make_broadcast("doc123", root, bytes, "collection1"),
                    Some("peer-1"),
                    true,
                    None,
                )
                .await
                .expect("each head is acked");
        }

        let mut pending = manager.pending_dag_cids();
        pending.sort_unstable();
        let mut expected = vec![new_root, unlinked_root];
        expected.sort_unstable();
        assert_eq!(
            pending, expected,
            "the linking head retires the old one; the unlinked one retires nothing"
        );
    }

    fn composite_over(priority: u64, field_name: &str, parents: Vec<Cid>) -> (Cid, Vec<u8>) {
        let (field_cid, _) = create_lww_block(field_name);
        let block = Block::new(
            CrdtDelta::Composite(CompositeDeltaPayload {
                collection_version_id: "schema1".to_string(),
                priority,
                status: 1,
            }),
            parents,
            vec![DAGLink::new(field_name, field_cid)],
        );
        let bytes = block.to_dag_cbor().expect("encode composite block");
        let cid = block.generate_cid().expect("generate composite cid");
        (cid, bytes)
    }

    /// Two heads of one document written concurrently on different peers
    /// reach a hub, which forwards both under its own peer ID. Neither links
    /// the other, so fetching one never fetches the other: each is its own
    /// obligation, whatever their priorities and in either order.
    #[nuclei::test]
    async fn sibling_heads_from_one_sender_are_both_retained() {
        let (base, _) = composite_over(1, "base", vec![]);
        let (left, left_bytes) = composite_over(2, "left", vec![base]);
        let (right, right_bytes) = composite_over(2, "right", vec![base]);
        let (higher, higher_bytes) = composite_over(3, "higher", vec![]);
        let pairs = [
            ((left, &left_bytes), (right, &right_bytes)),
            ((right, &right_bytes), (left, &left_bytes)),
            ((left, &left_bytes), (higher, &higher_bytes)),
            ((higher, &higher_bytes), (left, &left_bytes)),
        ];
        for ((first, first_bytes), (second, second_bytes)) in pairs {
            let store = Arc::new(RegolithStore::in_memory().unwrap());
            let blockstore = Arc::new(DefraBlockstore::new(store, true));
            let peer_state = Arc::new(PeerStateTracker::new());
            let (manager, _events) =
                SyncManager::new(blockstore, peer_state, SyncConfig::default());
            for (root, bytes) in [(first, first_bytes), (second, second_bytes)] {
                manager
                    .process_pushlog(
                        &make_broadcast("doc123", root, bytes.clone(), "collection1"),
                        Some("hub"),
                        true,
                        None,
                    )
                    .await
                    .expect("a sibling head is acked");
            }
            let mut pending = manager.pending_dag_cids();
            pending.sort_unstable();
            let mut expected = vec![first, second];
            expected.sort_unstable();
            assert_eq!(
                pending, expected,
                "an acked sibling head must stay registered until it merges"
            );
        }
    }

    /// A refused durable registration puts back the head it retired only
    /// while that head keeps its durable record: one merged and discharged
    /// meanwhile is not resurrected.
    #[nuclei::test]
    async fn refused_register_does_not_resurrect_a_root_merged_meanwhile() {
        let store = Arc::new(RegolithStore::in_memory().unwrap());
        let blockstore = Arc::new(DefraBlockstore::new(store.clone(), true));
        let peer_state = Arc::new(PeerStateTracker::new());
        let (manager, _events) = SyncManager::new(blockstore, peer_state, SyncConfig::default());
        let (old_root, old_bytes) = composite_with_priority(1, "old");
        let (new_root, new_bytes) = composite_over(2, "new", vec![old_root]);
        let pending_store = Arc::new(BlockingPendingDagStore::refusing(store, new_root));
        manager
            .install_pending_dag_store(pending_store.clone())
            .await;
        let manager = Arc::new(manager);
        manager
            .process_pushlog(
                &make_broadcast("doc123", old_root, old_bytes, "collection1"),
                Some("peer-1"),
                true,
                None,
            )
            .await
            .expect("the old head is acked");

        let process_manager = Arc::clone(&manager);
        let process = crate::rt::spawn(async move {
            process_manager
                .process_pushlog(
                    &make_broadcast("doc123", new_root, new_bytes, "collection1"),
                    Some("peer-1"),
                    true,
                    None,
                )
                .await
        });
        pending_store.register_entered.notified().await;
        manager.discharge_merged(&old_root).await;
        pending_store.register_release.notify_one();

        process
            .join()
            .await
            .expect("PushLog task should not panic")
            .expect_err("the refused head is nacked");
        assert_eq!(
            manager.pending_dag_cids(),
            Vec::<Cid>::new(),
            "a head discharged as merged must not come back with the rollback"
        );
    }

    /// A head that links the scope's current head retires it, even after a
    /// refused registration rolled back. The refused head had retired an
    /// older one, and a newer head retired the refused one before the refusal
    /// landed; putting the older head back must not make it current again.
    #[nuclei::test]
    async fn refused_register_does_not_move_the_scope_head_back() {
        let store = Arc::new(RegolithStore::in_memory().unwrap());
        let blockstore = Arc::new(DefraBlockstore::new(store.clone(), true));
        let peer_state = Arc::new(PeerStateTracker::new());
        let (manager, _events) = SyncManager::new(blockstore, peer_state, SyncConfig::default());
        let (old_root, old_bytes) = composite_with_priority(1, "old");
        let (refused_root, refused_bytes) = composite_over(2, "refused", vec![old_root]);
        let (newer_root, newer_bytes) = composite_over(3, "newer", vec![refused_root]);
        let (latest_root, latest_bytes) = composite_over(4, "latest", vec![newer_root]);
        let pending_store = Arc::new(BlockingPendingDagStore::refusing(store, refused_root));
        manager
            .install_pending_dag_store(pending_store.clone())
            .await;
        let manager = Arc::new(manager);
        let push = |root, bytes| make_broadcast("doc123", root, bytes, "collection1");
        manager
            .process_pushlog(&push(old_root, old_bytes), Some("peer-1"), true, None)
            .await
            .expect("the old head is acked");

        let process_manager = Arc::clone(&manager);
        let refused = push(refused_root, refused_bytes);
        let process = crate::rt::spawn(async move {
            process_manager
                .process_pushlog(&refused, Some("peer-1"), true, None)
                .await
        });
        pending_store.register_entered.notified().await;
        manager
            .process_pushlog(&push(newer_root, newer_bytes), Some("peer-1"), true, None)
            .await
            .expect("the newer head is acked");
        pending_store.register_release.notify_one();
        process
            .join()
            .await
            .expect("PushLog task should not panic")
            .expect_err("the refused head is nacked");

        manager
            .process_pushlog(&push(latest_root, latest_bytes), Some("peer-1"), true, None)
            .await
            .expect("the latest head is acked");
        let pending = manager.pending_dag_cids();
        assert!(
            pending.contains(&latest_root) && !pending.contains(&newer_root),
            "the head linking the scope's current head retires it: {pending:?}"
        );
    }

    /// The ack contract, checked at the boundary that answers the sender.
    ///
    /// A block that came out of processing neither merged nor pending has
    /// nothing left to finish it, and a success reply would stop the sender
    /// re-pushing it, the shape of the lost update seen in CI, where a node
    /// answered a push and then did nothing at all for the rest of the test.
    #[nuclei::test]
    async fn a_block_left_neither_merged_nor_pending_is_nacked_not_acked() {
        let store = Arc::new(RegolithStore::in_memory().unwrap());
        let blockstore = Arc::new(DefraBlockstore::new(store, true));
        let peer_state = Arc::new(PeerStateTracker::new());
        let (manager, _events) =
            SyncManager::new(blockstore.clone(), peer_state, SyncConfig::default());

        let (field_cid, _) = create_lww_block("name");
        let (composite_cid, composite_block) = create_composite_block("doc123", "name", field_cid);
        let broadcast = make_broadcast("doc123", composite_cid, composite_block, "collection1");

        let outcome = manager
            .assert_pushlog_left_durable_state(
                &composite_cid,
                &broadcast,
                Some("peer-1"),
                Processed::Shown,
            )
            .await;

        assert!(
            matches!(outcome, Err(Error::PushLogNotDurable { .. })),
            "an ack that leaves no state must be reported, got {outcome:?}"
        );
        assert_eq!(
            outcome
                .unwrap_err()
                .backpressure_reply_message()
                .expect("the sender is told to retry"),
            crate::error::RATE_LIMITED_MESSAGE,
            "the reply has to be the one the pusher retries on"
        );
    }

    #[nuclei::test]
    async fn process_pushlog_tracks_nested_missing_links_before_merge() {
        let store = Arc::new(RegolithStore::in_memory().unwrap());
        let blockstore = Arc::new(DefraBlockstore::new(store, true));
        let peer_state = Arc::new(PeerStateTracker::new());
        let (manager, mut events) =
            SyncManager::new(blockstore.clone(), peer_state, SyncConfig::default());

        let (field_cid, _field_block) = create_lww_block("name");
        let (composite_cid, composite_block) = create_composite_block("doc123", "name", field_cid);
        blockstore
            .put(&composite_cid, &composite_block)
            .await
            .expect("store composite block");

        let (collection_cid, collection_block) =
            create_collection_block("schema1", "doc123", composite_cid);

        manager
            .process_pushlog(
                &make_broadcast("doc123", collection_cid, collection_block, "collection1"),
                Some("peer-1"),
                false,
                None,
            )
            .await
            .expect("process pushlog");

        assert!(
            events.try_recv().is_err(),
            "registration must not dispatch outside the receiver clock"
        );

        assert_eq!(manager.pending_dag_count(), 1);
        assert_eq!(
            manager.pending_dag_missing(&collection_cid),
            vec![field_cid]
        );
        let due = manager.claim_due_pending_dag_retries(crate::rt::time::Instant::now());
        assert_eq!(due.len(), 1);
        assert_eq!(due[0].0, collection_cid);
        assert_eq!(due[0].1.missing, [field_cid].into_iter().collect());
    }

    #[nuclei::test]
    async fn legacy_dependency_pushlog_is_stored_without_becoming_a_head() {
        let store = Arc::new(RegolithStore::in_memory().unwrap());
        let blockstore = Arc::new(DefraBlockstore::new(store, true));
        let peer_state = Arc::new(PeerStateTracker::new());
        let (manager, mut events) =
            SyncManager::new(blockstore.clone(), peer_state, SyncConfig::default());

        let metadata = defra_core::cbor::to_vec(&"signature-metadata").unwrap();
        let metadata_cid = defra_core::block::generate_cid_from_bytes(&metadata).unwrap();
        manager
            .process_pushlog(
                &make_broadcast("doc123", metadata_cid, metadata, "collection1"),
                Some("old-rust-peer"),
                true,
                None,
            )
            .await
            .expect("legacy metadata should remain usable as a descendant");
        assert!(blockstore
            .has(&metadata_cid)
            .await
            .expect("metadata blockstore lookup"));
        assert_eq!(manager.pending_dag_count(), 0);
        assert!(events.try_recv().is_err());

        let (field_cid, field_block) = create_lww_block("name");
        manager
            .process_pushlog(
                &make_broadcast("doc123", field_cid, field_block, "collection1"),
                Some("old-rust-peer"),
                true,
                None,
            )
            .await
            .expect("legacy dependency should remain wire-compatible");

        assert!(blockstore.has(&field_cid).await.expect("blockstore lookup"));
        assert_eq!(manager.pending_dag_count(), 0);
        assert!(
            events.try_recv().is_err(),
            "a field block must not be merged or registered as a document head"
        );

        let (head_cid, head_block) = create_composite_block("doc123", "name", field_cid);
        manager
            .process_pushlog(
                &make_broadcast("doc123", head_cid, head_block, "collection1"),
                Some("old-rust-peer"),
                true,
                None,
            )
            .await
            .expect("the later composite head should use the stored descendant");

        assert!(manager.try_claim_pending_dag_dispatch(&head_cid, crate::rt::time::Instant::now()));
        assert!(manager
            .retry_pending_dag(&head_cid)
            .await
            .expect("receiver clock should find the locally complete DAG"));
        assert!(matches!(
            events.try_recv(),
            Ok(SyncEvent::DagReady { root_cid, .. }) if root_cid == head_cid
        ));
        assert_eq!(manager.pending_dag_count(), 1);
    }

    #[nuclei::test]
    async fn durable_registration_does_not_emit_after_receiver_clock_claims_fetch() {
        let store = Arc::new(RegolithStore::in_memory().unwrap());
        let blockstore = Arc::new(DefraBlockstore::new(store.clone(), true));
        let peer_state = Arc::new(PeerStateTracker::new());
        let (manager, mut events) =
            SyncManager::new(blockstore.clone(), peer_state, SyncConfig::default());
        let pending_store = Arc::new(BlockingPendingDagStore::new(store));
        manager
            .install_pending_dag_store(pending_store.clone())
            .await;
        let manager = Arc::new(manager);

        let (field_cid, _field_block) = create_lww_block("name");
        let (root_cid, root_block) = create_composite_block("doc123", "name", field_cid);
        let message = make_broadcast("doc123", root_cid, root_block, "collection1");

        let process_manager = Arc::clone(&manager);
        let process = crate::rt::spawn(async move {
            process_manager
                .process_pushlog(&message, Some("peer-1"), false, None)
                .await
        });

        pending_store.register_entered.notified().await;
        let claimed = manager.claim_due_pending_dag_retries(crate::rt::time::Instant::now());
        assert_eq!(
            claimed.len(),
            0,
            "the receiver clock must not claim before durable registration"
        );
        pending_store.register_release.notify_one();

        process
            .join()
            .await
            .expect("PushLog task should not panic")
            .expect("durable registration should still succeed");
        assert!(
            events.try_recv().is_err(),
            "the PushLog path must not emit outside the receiver clock"
        );
        let claimed = manager.claim_due_pending_dag_retries(crate::rt::time::Instant::now());
        assert_eq!(claimed.len(), 1);
        assert_eq!(claimed[0].0, root_cid);
    }

    #[nuclei::test]
    async fn durable_registration_does_not_depend_on_fetch_event_receiver() {
        let store = Arc::new(RegolithStore::in_memory().unwrap());
        let blockstore = Arc::new(DefraBlockstore::new(store, true));
        let peer_state = Arc::new(PeerStateTracker::new());
        let (manager, events) =
            SyncManager::new(blockstore.clone(), peer_state, SyncConfig::default());
        drop(events);

        let (field_cid, _field_block) = create_lww_block("name");
        let (composite_cid, composite_block) = create_composite_block("doc123", "name", field_cid);
        blockstore
            .put(&composite_cid, &composite_block)
            .await
            .expect("store composite block");

        let (collection_cid, collection_block) =
            create_collection_block("schema1", "doc123", composite_cid);

        let result = manager
            .process_pushlog(
                &make_broadcast("doc123", collection_cid, collection_block, "collection1"),
                Some("peer-1"),
                false,
                None,
            )
            .await;

        result.expect("durable registration should own recovery without an event receiver");
        assert_eq!(manager.pending_dag_count(), 1);
        assert_eq!(
            manager
                .claim_due_pending_dag_retries(crate::rt::time::Instant::now())
                .len(),
            1
        );
    }

    #[nuclei::test]
    async fn conformance_same_cid_concurrent_announcements_are_idempotent() {
        const ANNOUNCEMENT_COUNT: usize = 8;

        let store = Arc::new(RegolithStore::in_memory().unwrap());
        let blockstore = Arc::new(DefraBlockstore::new(store.clone(), true));
        let peer_state = Arc::new(PeerStateTracker::new());
        let config = SyncConfig {
            event_buffer_size: 1,
            ..SyncConfig::default()
        };
        let (manager, mut events) = SyncManager::new(blockstore, peer_state, config);
        let pending_store = Arc::new(BlockingPendingDagStore::new(store));
        manager
            .install_pending_dag_store(pending_store.clone())
            .await;
        let manager = Arc::new(manager);

        let (field_cid, _field_block) = create_lww_block("name");
        let (root_cid, root_block) = create_composite_block("doc123", "name", field_cid);
        let message = Arc::new(make_broadcast(
            "doc123",
            root_cid,
            root_block,
            "collection1",
        ));

        let owner_manager = Arc::clone(&manager);
        let owner_message = Arc::clone(&message);
        let owner = crate::rt::spawn(async move {
            owner_manager
                .process_pushlog(&owner_message, Some("peer-0"), false, None)
                .await
        });

        pending_store.register_entered.notified().await;
        assert_eq!(manager.pending_dag_count(), 1);

        let mut suppressed = Vec::new();
        for peer in 1..ANNOUNCEMENT_COUNT {
            let manager = Arc::clone(&manager);
            let message = Arc::clone(&message);
            suppressed.push(crate::rt::spawn(async move {
                let peer = format!("peer-{peer}");
                manager
                    .process_pushlog(&message, Some(&peer), false, None)
                    .await
            }));
        }

        crate::rt::time::timeout(Duration::from_secs(1), async {
            for task in suppressed {
                let result = task.join().await.expect("suppressed task should not panic");
                assert!(
                    matches!(
                        result,
                        Err(Error::PushLogInFlight { ref cid }) if cid == &root_cid.to_string()
                    ),
                    "a duplicate must not ack before the owner establishes recovery state"
                );
            }
        })
        .await
        .expect("same-CID announcements should exit while the owner is still in flight");

        assert_eq!(
            manager.diagnostics().snapshot().single_flight_suppressed,
            (ANNOUNCEMENT_COUNT - 1) as u64
        );
        assert_eq!(manager.pending_dag_count(), 1);
        assert_eq!(manager.process_queue.active_count(), 1);

        pending_store.register_release.notify_one();
        owner
            .join()
            .await
            .expect("owner task should not panic")
            .expect("owner should complete");

        assert!(events.try_recv().is_err());
        let claimed = manager.claim_due_pending_dag_retries(crate::rt::time::Instant::now());
        assert_eq!(claimed.len(), 1);
        assert_eq!(claimed[0].0, root_cid);
        assert_eq!(manager.pending_dag_count(), 1);
        assert_eq!(manager.process_queue.active_count(), 0);

        let _guard = manager
            .process_queue
            .try_acquire_nowait(&root_cid)
            .expect("simulate a later receive owner");
        manager
            .process_pushlog(&message, Some("peer-8"), false, None)
            .await
            .expect("an established pending registration can ack a duplicate");
    }

    #[nuclei::test]
    async fn explicit_replay_nacks_in_flight_then_succeeds_after_owner_completes() {
        let store = Arc::new(RegolithStore::in_memory().unwrap());
        let blockstore = Arc::new(DefraBlockstore::new(store, true));
        let peer_state = Arc::new(PeerStateTracker::new());
        let config = SyncConfig {
            event_buffer_size: 1,
            ..SyncConfig::default()
        };
        let (manager, _events) = SyncManager::new(blockstore.clone(), peer_state, config);
        let (field_cid, field_block) = create_lww_block("name");
        blockstore
            .put(&field_cid, &field_block)
            .await
            .expect("store composite dependency");
        let (cid, block) = create_composite_block("doc123", "name", field_cid);
        let message = Arc::new(make_broadcast("doc123", cid, block, "collection1"));
        let authorization = ExplicitReplayAuthorization {
            source_peer_id: "peer-1".to_string(),
            target_peer_id: "peer-2".to_string(),
            collection_id: "collection1".to_string(),
            authorizer_did: "creator1".to_string(),
            expires_at: u64::MAX,
            capability: None,
        };

        let owner = manager
            .process_queue
            .try_acquire_nowait(&cid)
            .expect("simulate the ordinary announcement owner");

        let replay_result = crate::rt::time::timeout(
            Duration::from_secs(1),
            manager.process_pushlog(&message, Some("peer-1"), true, Some(authorization.clone())),
        )
        .await
        .expect("explicit replay must not retain a transport task behind the owner");
        assert!(matches!(
            replay_result,
            Err(Error::PushLogInFlight { cid: ref busy_cid }) if busy_cid == &cid.to_string()
        ));

        drop(owner);
        manager
            .process_pushlog(&message, Some("peer-1"), false, None)
            .await
            .expect("ordinary announcement should durably register");
        manager
            .process_pushlog(&message, Some("peer-1"), true, Some(authorization.clone()))
            .await
            .expect("durable sender retry should succeed after the owner completes");
        assert_eq!(manager.pending_dag_count(), 1);
        let pending = manager
            .pending_dag_snapshot(&cid)
            .expect("receiver obligation remains live");
        assert_eq!(
            pending.explicit_replay_authorization.as_ref(),
            Some(&authorization)
        );
        assert_eq!(pending.source_peer.as_deref(), Some("peer-1"));
    }

    #[nuclei::test]
    async fn merged_head_exits_before_block_verification_or_registration() {
        let store = Arc::new(RegolithStore::in_memory().unwrap());
        let blockstore = Arc::new(DefraBlockstore::new(store, true));
        let peer_state = Arc::new(PeerStateTracker::new());
        let (manager, mut events) =
            SyncManager::new(blockstore.clone(), peer_state, SyncConfig::default());

        let (cid, block) = create_lww_block("name");
        blockstore.put(&cid, &block).await.expect("store block");
        blockstore
            .mark_as_merged(&cid)
            .await
            .expect("mark block merged");

        let invalid_reannouncement =
            make_broadcast("doc123", cid, vec![0xff; 1024 * 1024], "collection1");
        manager
            .process_pushlog(&invalid_reannouncement, Some("peer-1"), false, None)
            .await
            .expect("merged fast path should not inspect the pushed block");

        assert_eq!(manager.pending_dag_count(), 0);
        assert_eq!(manager.diagnostics().snapshot().already_merged_fast_path, 1);
        assert!(matches!(
            events.try_recv(),
            Err(crate::Error::EventReceive(
                crate::rt::mpsc::error::TryRecvError::Empty
            ))
        ));
    }

    /// A dependency outside the resident window is still a dependency: at
    /// capacity it enters, while an unrelated block is still shed.
    #[nuclei::test]
    async fn capacity_admits_a_dependency_outside_the_resident_window() {
        let store = Arc::new(RegolithStore::in_memory().unwrap());
        let blockstore = Arc::new(DefraBlockstore::new(store, true));
        let peer_state = Arc::new(PeerStateTracker::new());
        let config = SyncConfig {
            max_pending_dags: 1,
            max_pending_frontier_per_root: 1,
            ..SyncConfig::default()
        };
        let (manager, _events) = SyncManager::new(blockstore.clone(), peer_state, config);

        // A root linking two leaves: only one is resident.
        let (leaf_a, leaf_a_block) = create_lww_block("a");
        let (leaf_b, leaf_b_block) = create_lww_block("b");
        let block = defra_core::Block::new(
            defra_core::CrdtDelta::Composite(defra_core::CompositeDeltaPayload {
                collection_version_id: "collection1".to_string(),
                priority: 1,
                status: 1,
            }),
            vec![],
            vec![
                defra_core::DAGLink::new("a", leaf_a),
                defra_core::DAGLink::new("b", leaf_b),
            ],
        );
        let (root_cid, root_block) = (
            block.generate_cid().expect("root cid"),
            block.to_dag_cbor().expect("root bytes"),
        );
        manager
            .process_pushlog(
                &make_broadcast("doc123", root_cid, root_block, "collection1"),
                Some("peer-1"),
                false,
                None,
            )
            .await
            .expect("fill pending DAG registry");

        // Whichever leaf is not resident is the off-window dependency.
        let resident = manager.pending_dag_missing(&root_cid);
        assert_eq!(resident.len(), 1, "one link is resident");
        let (off_window, off_window_block) = if resident[0] == leaf_a {
            (leaf_b, &leaf_b_block)
        } else {
            (leaf_a, &leaf_a_block)
        };
        assert!(!resident.contains(&off_window));

        manager
            .process_pushlog(
                &make_broadcast(
                    "doc123",
                    off_window,
                    off_window_block.clone(),
                    "collection1",
                ),
                Some("peer-1"),
                false,
                None,
            )
            .await
            .expect("an off-window dependency must still enter at capacity");
        assert!(blockstore
            .has(&off_window)
            .await
            .expect("stored dependency"));

        // An unrelated block at the same capacity is still shed.
        let (unrelated, unrelated_block) = create_lww_block("unrelated");
        let result = manager
            .process_pushlog(
                &make_broadcast("doc999", unrelated, unrelated_block, "collection1"),
                Some("peer-2"),
                false,
                None,
            )
            .await;
        assert!(matches!(result, Err(Error::PendingDagCapacity { max: 1 })));
    }

    /// A window can fill again while links are still unindexed: the omitted
    /// leaf is still a dependency and still enters at capacity.
    #[nuclei::test]
    async fn capacity_admits_an_omitted_leaf_after_the_window_refills() {
        let store = Arc::new(RegolithStore::in_memory().unwrap());
        let blockstore = Arc::new(DefraBlockstore::new(store, true));
        let peer_state = Arc::new(PeerStateTracker::new());
        let config = SyncConfig {
            max_pending_dags: 1,
            max_pending_frontier_per_root: 2,
            ..SyncConfig::default()
        };
        let (manager, _events) = SyncManager::new(blockstore.clone(), peer_state, config);

        // The window initially holds both fields. The first field has two
        // absent parents, only one of which will fit when that field arrives.
        let ancestors = ["left", "right"].map(|value| {
            let block = Block::new(
                CrdtDelta::Lww(LwwDeltaPayload {
                    field_name: "history".to_string(),
                    priority: 1,
                    collection_version_id: "collection1".to_string(),
                    data: value.as_bytes().to_vec(),
                }),
                vec![],
                vec![],
            );
            (block.generate_cid().unwrap(), block.to_dag_cbor().unwrap())
        });
        let field = Block::new(
            CrdtDelta::Lww(LwwDeltaPayload {
                field_name: "history".to_string(),
                priority: 2,
                collection_version_id: "collection1".to_string(),
                data: b"current".to_vec(),
            }),
            ancestors.iter().map(|(cid, _)| *cid).collect(),
            vec![],
        );
        let field_cid = field.generate_cid().unwrap();
        let field_bytes = field.to_dag_cbor().unwrap();
        let (sibling, _) = create_lww_block("sibling");
        let block = defra_core::Block::new(
            defra_core::CrdtDelta::Composite(defra_core::CompositeDeltaPayload {
                collection_version_id: "collection1".to_string(),
                priority: 1,
                status: 1,
            }),
            vec![],
            vec![
                DAGLink::new("history", field_cid),
                DAGLink::new("sibling", sibling),
            ],
        );
        let (root_cid, root_block) = (
            block.generate_cid().expect("root cid"),
            block.to_dag_cbor().expect("root bytes"),
        );
        manager
            .process_pushlog(
                &make_broadcast("doc123", root_cid, root_block, "collection1"),
                Some("peer-1"),
                false,
                None,
            )
            .await
            .expect("fill pending DAG registry");

        // The arrival fills its old place with one parent. The other field
        // keeps its place, leaving the second parent off-window.
        manager
            .process_pushlog(
                &make_broadcast("doc123", field_cid, field_bytes, "collection1"),
                Some("peer-1"),
                false,
                None,
            )
            .await
            .expect("resident field");

        let resident = manager.pending_dag_missing(&root_cid);
        assert_eq!(resident.len(), 2, "the window filled again");
        assert!(resident.contains(&sibling), "the sibling kept its place");
        let (omitted, omitted_bytes) = ancestors
            .into_iter()
            .find(|(cid, _)| !resident.contains(cid))
            .expect("one parent was omitted");
        manager
            .process_pushlog(
                &make_broadcast("doc123", omitted, omitted_bytes, "collection1"),
                Some("peer-1"),
                false,
                None,
            )
            .await
            .expect("an omitted parent must still enter at capacity");
        assert!(blockstore
            .has(&omitted)
            .await
            .expect("stored omitted parent"));

        let (unrelated, unrelated_block) = create_lww_block("unrelated");
        let result = manager
            .process_pushlog(
                &make_broadcast("doc999", unrelated, unrelated_block, "collection1"),
                Some("peer-2"),
                false,
                None,
            )
            .await;
        assert!(matches!(result, Err(Error::PendingDagCapacity { max: 1 })));
    }

    #[nuclei::test]
    async fn pending_capacity_sheds_unrelated_blocks_but_accepts_missing_dependency() {
        let store = Arc::new(RegolithStore::in_memory().unwrap());
        let blockstore = Arc::new(DefraBlockstore::new(store, true));
        let peer_state = Arc::new(PeerStateTracker::new());
        let config = SyncConfig {
            max_pending_dags: 1,
            ..SyncConfig::default()
        };
        let (manager, mut events) = SyncManager::new(blockstore.clone(), peer_state, config);

        let (missing_cid, missing_block) = create_lww_block("missing");
        let (first_cid, first_block) = create_composite_block("doc123", "name", missing_cid);
        manager
            .process_pushlog(
                &make_broadcast("doc123", first_cid, first_block, "collection1"),
                Some("peer-1"),
                false,
                None,
            )
            .await
            .expect("fill pending DAG registry");
        assert!(events.try_recv().is_err());

        let (rejected_cid, rejected_block) = create_lww_block("rejected");
        let result = manager
            .process_pushlog(
                &make_broadcast("doc456", rejected_cid, rejected_block, "collection1"),
                Some("peer-2"),
                false,
                None,
            )
            .await;

        assert!(matches!(result, Err(Error::PendingDagCapacity { max: 1 })));
        assert_eq!(
            manager.diagnostics().snapshot().pending_dag_capacity_shed,
            1
        );
        assert!(!blockstore
            .has(&rejected_cid)
            .await
            .expect("check rejected block"));
        assert_eq!(manager.pending_dag_count(), 1);

        manager
            .process_pushlog(
                &make_broadcast("doc123", missing_cid, missing_block, "collection1"),
                Some("peer-1"),
                false,
                None,
            )
            .await
            .expect("missing dependency must bypass the full registry");

        assert!(blockstore
            .has(&missing_cid)
            .await
            .expect("check missing dependency"));
        assert_eq!(
            manager.pending_dag_count(),
            1,
            "receiving the final dependency is not terminal before merge/mark"
        );
    }
}
