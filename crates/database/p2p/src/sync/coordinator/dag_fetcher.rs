//! Poll-based DAG fetcher for DocSync and BranchableSync.
//!
//! Tries a bounded CAR descendant closure from the known missing frontier,
//! then recomputes that frontier for any remaining blocks.
//! Stalled batches rotate across the context's providers under a per-attempt
//! stall budget, timed-out transport queries are cancelled at the end of their
//! poll window, and incomplete fetches are retried with backoff before the
//! failure is escalated (#1093).

use std::sync::Arc;
use std::time::Duration;

use crate::rt::mpsc;
use crate::rt::time::Instant;
use blockstore::{Blockstore, DynBlockstore};
use cid::Cid;
use futures::FutureExt;
use rapidhash::{HashSetExt, RapidHashSet};
use tracing::{debug, error, info, warn};

use super::closure_depth::ClosureDepth;
use super::dag_context::DagFetchContext;
use super::dag_retry::{
    retry_backoff, ProviderRotation, BUSY_RETRIES_PER_DISPATCH, CLOCK_ATTEMPT_QUANTUM,
    FAST_REFUSAL, MAX_FETCH_ATTEMPTS, MAX_FREE_REFUSALS,
};
use super::fetch_failures::{FetchFailures, WindowFailure};
use super::fetch_logs::{log_exhausted, log_no_progress_batch, log_retry};
use super::provider_health::ProviderHealth;
use super::rooted_request::rooted_request;
use super::DagFetchLimiter;
use crate::message::HeldCids;
use crate::sync::arbitration::AttemptSample;
use crate::sync::car::{extract_links, CAR_MAX_BLOCKS, MAX_HAVE_CIDS, MAX_PRESENT_CIDS};
use crate::sync::manager::links::{
    extract_ipld_links, frontier_or_unknown, walk_missing_links, WalkEnd,
};
use crate::sync::manager::SyncEvent;
use crate::sync::manager::{FetchCompletion, SyncDiagnostics};
use crate::transport::{DynTransport, FetchFailureCause, P2PTransport, PeerId};

pub(crate) const SELECTIVE_FETCH_BATCH_SIZE: usize = 2048;
const MAX_CHECKPOINT_RESTORES_PER_ATTEMPT: usize = 128;
/// Outer owner watchdog for a transport block-sync response.
///
/// pinc bounds a CAR fetch at its block sync timeout, 30 seconds by default.
/// The receiver owner must outlive that bound so the transport completion
/// event, rather than a racing shorter poll window, decides when a productive
/// CAR stream is reaped.
pub const BLOCK_SYNC_COMPLETION_WATCHDOG: Duration = Duration::from_secs(35);

// The free refusals of one attempt together cost at most one fetch window.
const _: () = assert!(
    MAX_FREE_REFUSALS as u64 * FAST_REFUSAL.as_secs() <= BLOCK_SYNC_COMPLETION_WATCHDOG.as_secs()
);

/// How long a successful transport completion may wait for its blocks to
/// become durable locally. The transport reports success once it has handed
/// over every block, and the coordinator stores those blocks on
/// independent tasks, so the completion regularly overtakes the puts (B0
/// rust-0: 4 ms lead, ~25 ms per put). Reading that as a stall cost the
/// dispatch a 2 s retry backoff while it held a fetch slot.
const SUCCESS_LANDING_GRACE: Duration = Duration::from_secs(1);
/// Defensive ceiling on selective-fetch DAG-walk iterations.
///
/// Each iteration reveals and fetches the next frontier of missing blocks
/// (`find_all_missing_links` can only traverse into blocks already present), so
/// the walk runs roughly once per layer of the missing sub-DAG. The real loop
/// terminator is the `!made_progress` break — this ceiling only guards against a
/// peer that dribbles blocks indefinitely. It must stay well above any realistic
/// DAG depth: the previous fixed cap of 20 stranded any document with a longer
/// unreplicated update history unmerged, even while the walk was still making
/// progress every iteration.
const MAX_DAG_WALK_ITERATIONS: usize = 100_000;

#[derive(Debug, Clone, PartialEq, Eq)]
enum FetchBatchOutcome {
    Complete,
    Partial,
    NoProgress(FetchFailures),
    Deferred,
    ProviderBusy,
    Unservable,
}

/// Outcome of one provider's poll window, as seen by the rotation loop.
///
/// `Stalled` (the watchdog elapsed with zero blocks), `Failed` (the transport
/// failed, but only after `FAST_REFUSAL`) and `Superseded` consume attempt
/// stall budget alike; `FailedFast` (the transport failed within
/// `FAST_REFUSAL`) spends a free refusal first; `SendFailed` (the query never
/// left) and `Busy` (the provider shed it) cost a rotation slot but no time.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ProviderWindowOutcome {
    Complete,
    Partial,
    Stalled,
    Failed(FetchFailureCause),
    Superseded,
    SendFailed,
    FailedFast(FetchFailureCause),
    Busy,
    Deferred,
    SizeLimit(Cid),
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum FetchAttemptOutcome {
    /// The DAG is local; carries the root block.
    Complete(bytes::Bytes),
    /// The missing block count, and why this attempt's windows failed.
    Incomplete(usize, FetchFailures),
    Deferred,
    ProviderBusy,
    Unservable,
    /// A clock-dispatched attempt still making progress reached its quantum.
    Preempted,
}

/// How a fetch task ended, for the per-root clock that dispatched it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum FetchTaskEnd {
    /// Done for this dispatch: the root is due again a backoff from now.
    Settled,
    /// Still making progress at its quantum: due again at once, behind every
    /// root already due.
    Preempted,
    /// Gave its slot back before any network attempt because its source
    /// peer's permits were taken: due again at once, without counting the
    /// dispatch.
    Contended,
}

/// Fetch an entire DAG rooted at `root_cid`.
///
/// Strategy: try CAR fetch first (one round-trip), then selective block fetch
/// for any missing blocks, rotating providers on stalls. Incomplete attempts
/// are retried with backoff; terminal failure is logged at ERROR because the
/// document cannot converge until the root is announced again.
///
/// A fetch the per-root retry clock dispatched makes one attempt and returns:
/// the clock owns that root's retries and backoff, and a slot held through
/// retries would keep every other due root waiting behind it. Such a root is
/// reported exhausted once per `MAX_FETCH_ATTEMPTS` incomplete attempts. An
/// attempt that keeps making progress ends at `CLOCK_ATTEMPT_QUANTUM`, at its
/// next window boundary, keeping what it fetched (`FetchTaskEnd::Preempted`).
/// The `AttemptSample` beside it feeds the root's estimators and nothing else.
///
/// A limiter permit is held only for the duration of each network attempt: the
/// local DAG walk that decides what to ask for runs before the first attempt
/// takes a permit, and permits are released during backoff sleeps and before a
/// complete DAG waits for room in the merge loop's channel. A clock-dispatched
/// fetch arrives with its source peer's reservation; that reservation is also
/// returned before the local walk. The attempt defers if its peer permit is
/// busy, and waits for a global permit after reserving the peer. Every issued transport query is
/// reaped via `cancel_sync` at the end of its poll window, so releasing a permit
/// never leaves stalled fetch work running in the transport.
///
/// A document's fetches run one at a time (see [`super::doc_claim`]): a root
/// waits, without its peer permit, for the running fetch of its document, then
/// names the roots that fetch completed as haves.
pub async fn poll_fetch_dag<B, T>(
    transport: T,
    blockstore: Arc<B>,
    event_tx: mpsc::Sender<SyncEvent>,
    root_cid: Cid,
    context: DagFetchContext,
    limiter: DagFetchLimiter,
    diagnostics: Arc<SyncDiagnostics>,
) -> (FetchTaskEnd, AttemptSample)
where
    B: Blockstore + 'static,
    T: P2PTransport,
{
    poll_fetch_dag_erased(
        DynTransport::from_transport(transport),
        DynBlockstore::into_dyn_arc(blockstore),
        event_tx,
        root_cid,
        context,
        limiter,
        diagnostics,
    )
    .await
}

/// Roots whose needed closure is still held locally, handed completed roots
/// first within [`MAX_HAVE_CIDS`], then the caller's own haves.
///
/// A provider treats each named have as held with its whole closure and sends
/// none of it, so a remembered or caller-supplied root whose block or any
/// needed link reachable from it was deleted locally cannot be named. The walk
/// mirrors the local missing-link walk: a merged block ends it, since both
/// sides already treat that subtree as complete, so an all-merged history costs
/// no block reads. Every other reachable link `extract_ipld_links` reports
/// (which leaves out encryption links no provider serves) must be stored and
/// parseable. Memoization through `known_held` shares one walk across the whole
/// list, and [`CAR_MAX_BLOCKS`] caps the blocks examined per fetch; roots that
/// reach the cap are left out, which only loses deduplication. Blockstore
/// errors are logged and leave the root out.
async fn held_completed_roots(
    blockstore: &dyn Blockstore,
    handed: &[Cid],
    caller: &[Cid],
    known_held: &mut rapidhash::RapidHashSet<Cid>,
    examined: &mut usize,
    diagnostics: &SyncDiagnostics,
) -> Vec<Cid> {
    let mut valid = Vec::with_capacity(MAX_HAVE_CIDS);
    let mut considered = rapidhash::RapidHashSet::new();
    for root in handed.iter().chain(caller) {
        if valid.len() >= MAX_HAVE_CIDS {
            break;
        }
        if !considered.insert(*root) {
            continue;
        }
        match closure_is_held(blockstore, *root, known_held, examined, diagnostics).await {
            Ok(true) => valid.push(*root),
            Ok(false) => {}
            Err(error) => debug!(
                root_cid = %root,
                error = %error,
                "Could not validate DAG fetch have; leaving it out"
            ),
        }
    }
    valid
}

/// Whether `root` and every unmerged link reachable from it are stored and
/// parseable. Traversal stops at merged blocks, which the local missing-link
/// walk also treats as complete. Only blocks from a completed walk, including
/// merged stops, enter `known_held`, so a failed walk never makes a later root
/// skip its part.
async fn closure_is_held(
    blockstore: &dyn Blockstore,
    root: Cid,
    known_held: &mut rapidhash::RapidHashSet<Cid>,
    examined: &mut usize,
    diagnostics: &SyncDiagnostics,
) -> Result<bool, blockstore::Error> {
    if known_held.contains(&root) {
        return Ok(true);
    }
    let mut seen = rapidhash::RapidHashSet::new();
    let mut stack = vec![root];
    while let Some(cid) = stack.pop() {
        if known_held.contains(&cid) || !seen.insert(cid) {
            continue;
        }
        if *examined >= CAR_MAX_BLOCKS {
            diagnostics.record_dag_fetch_have_walk_capped();
            debug!(
                root_cid = %root,
                examined = *examined,
                "DAG fetch have closure walk hit the examined-block cap; leaving the have out"
            );
            return Ok(false);
        }
        *examined += 1;
        if blockstore.is_merged(&cid).await? {
            continue;
        }
        let Some(data) = blockstore.get(&cid).await? else {
            return Ok(false);
        };
        let Ok(links) = extract_ipld_links(&data) else {
            return Ok(false);
        };
        stack.extend(links);
    }
    known_held.extend(seen);
    Ok(true)
}

pub(crate) async fn poll_fetch_dag_erased(
    transport: DynTransport,
    blockstore: Arc<DynBlockstore>,
    event_tx: mpsc::Sender<SyncEvent>,
    root_cid: Cid,
    mut context: DagFetchContext,
    limiter: DagFetchLimiter,
    diagnostics: Arc<SyncDiagnostics>,
) -> (FetchTaskEnd, AttemptSample) {
    // Local work and the document claim must not hold the source peer's
    // reservation or a global fetch permit: a slow disk walk or a queued root
    // would otherwise delay every other root from that peer.
    drop(context.take_peer_permit());
    if context.doc_id.is_empty() {
        return poll_fetch_dag_claimed(
            transport,
            blockstore,
            event_tx,
            root_cid,
            context,
            limiter,
            diagnostics,
        )
        .await;
    }
    let Some(mut claim) = limiter.claim_doc(&context.doc_id, &diagnostics).await else {
        return (FetchTaskEnd::Settled, AttemptSample::Skipped);
    };
    if !context.is_current() {
        debug!(
            root_cid = %root_cid,
            doc_id = %context.doc_id,
            collection_id = %context.collection_id,
            "Stopping fetch for superseded sender/scope head"
        );
        return (FetchTaskEnd::Settled, AttemptSample::Skipped);
    }
    if !claim.handed().is_empty() || !context.haves().is_empty() {
        // Handed roots go first within MAX_HAVE_CIDS; the context's own haves
        // fill the remaining slots. A completed root or caller have can lose
        // part of its closure locally afterwards (history prune, purge, orphan
        // collection), sometimes while its composite remains, so name only
        // roots whose needed closure is still held. One memoized, bounded walk
        // serves both lists.
        let mut known_held = rapidhash::RapidHashSet::new();
        let mut examined = 0usize;
        let haves = held_completed_roots(
            blockstore.inner().as_ref(),
            claim.handed(),
            context.haves(),
            &mut known_held,
            &mut examined,
            &diagnostics,
        )
        .await;
        context = context.with_haves(haves);
    }
    let end = poll_fetch_dag_claimed(
        transport,
        blockstore,
        event_tx,
        root_cid,
        context,
        limiter,
        diagnostics,
    )
    .await;
    if matches!(end.1, AttemptSample::Complete) {
        claim.completed(root_cid);
    }
    end
}

async fn poll_fetch_dag_claimed(
    transport: DynTransport,
    blockstore: Arc<DynBlockstore>,
    event_tx: mpsc::Sender<SyncEvent>,
    root_cid: Cid,
    mut context: DagFetchContext,
    limiter: DagFetchLimiter,
    diagnostics: Arc<SyncDiagnostics>,
) -> (FetchTaskEnd, AttemptSample) {
    let bs = blockstore.inner().as_ref();
    let local = local_missing_links(bs, &root_cid, &diagnostics, &context).await;
    if let Some((root_data, missing)) = local.as_ref() {
        if missing.as_ref().is_some_and(Vec::is_empty) {
            if !emit_dag_ready(&event_tx, root_cid, &context, root_data).await {
                return (FetchTaskEnd::Settled, AttemptSample::Skipped);
            }
            return (FetchTaskEnd::Settled, AttemptSample::Complete);
        }
        let held = held_below_root(bs, root_cid, root_data, context.haves()).await;
        context = context.with_held(held);
    }
    // The walk just taken names the whole DAG, so it is the evidence for
    // providers outside the resident window — one walk serves discovery and
    // the fetch, and no stale dispatch result is trusted.
    if let Some((_, Some(walk))) = local.as_ref() {
        for peer in context.providers_for(walk) {
            context = context.with_discovered_provider(peer);
        }
    }
    let health = limiter.provider_health();
    let stats = transport.fetch_stats().await.unwrap_or_default();
    let ranking = health.rank(context.providers(), &stats, Instant::now());
    diagnostics.record_provider_ranking(ranking.demoted, ranking.cooling);
    let mut providers = ProviderRotation::new(ranking.peers);
    debug!(
        root_cid = %root_cid,
        doc_id = %context.doc_id,
        collection_id = %context.collection_id,
        source_peer = %context.source_peer,
        provider_count = providers.len(),
        is_explicit_replicator = context.is_explicit_replicator,
        "Starting DAG fetch (CAR-first, selective block fallback)"
    );

    // A durable provider identity is reconnectable, not continuously
    // connected. When every qualified provider is temporarily unavailable,
    // leave the obligation with the authoritative per-root retry clock. This
    // is a paced deferral, not bounded-fetch exhaustion and not another retry
    // owner.
    if no_provider_is_connected(&transport, providers.peers(), &root_cid).await {
        diagnostics.record_pending_dag_fetch_deferred_unavailable();
        debug!(
            root_cid = %root_cid,
            providers = ?providers.peers(),
            "Deferring pending DAG fetch until a qualified provider reconnects"
        );
        trace_stall(&context, root_cid);
        return (FetchTaskEnd::Settled, AttemptSample::Skipped);
    }

    let mut remaining_count = 0usize;
    let mut last_failures = FetchFailures::default();
    let mut sample = AttemptSample::Skipped;
    let (attempts, mut busy_retries) = if context.is_clock_owned() {
        (1, 0)
    } else {
        (MAX_FETCH_ATTEMPTS, BUSY_RETRIES_PER_DISPATCH)
    };
    let mut opening = Some(local);
    for attempt in 1..=attempts {
        if !context.is_current() {
            debug!(
                root_cid = %root_cid,
                doc_id = %context.doc_id,
                collection_id = %context.collection_id,
                "Stopping fetch for superseded sender/scope head"
            );
            return (FetchTaskEnd::Settled, sample);
        }
        if attempt > 1 {
            let backoff = retry_backoff(attempt);
            log_retry(
                &root_cid,
                &context,
                attempt,
                remaining_count,
                backoff,
                &last_failures,
                diagnostics.dag_fetch_logs(),
            );
            crate::rt::time::sleep(backoff).await;
        }

        // A shed attempt repeats in place without consuming `attempt`.
        let outcome = loop {
            let local = match opening.take() {
                Some(local) => local,
                None => local_missing_links(bs, &root_cid, &diagnostics, &context).await,
            };
            let prewalked_missing = match local {
                Some((root_data, Some(missing))) if missing.is_empty() => {
                    if !emit_dag_ready(&event_tx, root_cid, &context, &root_data).await {
                        return (FetchTaskEnd::Settled, AttemptSample::Skipped);
                    }
                    return (FetchTaskEnd::Settled, AttemptSample::Complete);
                }
                Some((_, missing)) => missing,
                None => None,
            };
            let mut reserved = context.take_peer_permit();
            if context.is_clock_owned() && reserved.is_none() {
                reserved = limiter.try_reserve_peer(context.source_peer.as_str());
                if reserved.is_none() {
                    diagnostics.record_pending_dag_fetch_deferred_contention();
                    debug!(
                        root_cid = %root_cid,
                        doc_id = %context.doc_id,
                        attempt,
                        "DAG fetch peer permit is busy; returning the slot to its retry clock"
                    );
                    trace_stall(&context, root_cid);
                    return (FetchTaskEnd::Contended, AttemptSample::Skipped);
                }
            }
            let permits = limiter.acquire(&context.source_peer, reserved).await;
            let Some(permits) = permits else {
                debug!(
                    root_cid = %root_cid,
                    doc_id = %context.doc_id,
                    attempt = attempt,
                    "DAG fetch limiter closed, abandoning fetch"
                );
                return (FetchTaskEnd::Settled, sample);
            };
            if !context.is_current() {
                return (FetchTaskEnd::Settled, sample);
            }
            trace_permits_taken(&context, root_cid);
            let started = Instant::now();
            let mut state = ProviderFetchState::new(&mut providers, health, diagnostics.as_ref())
                .with_quantum(context.is_clock_owned());
            let outcome = fetch_dag_attempt(
                &transport,
                bs,
                root_cid,
                &mut context,
                &mut state,
                prewalked_missing,
            )
            .await;
            sample = attempt_sample(&outcome, started.elapsed(), providers.attempt_progressed());
            if !context.is_clock_owned() {
                crate::model_trace!(PullEnd {
                    provider: context.source_peer.as_str(),
                });
            }
            if outcome != FetchAttemptOutcome::ProviderBusy || busy_retries == 0 {
                break outcome;
            }
            busy_retries -= 1;
            drop(permits);
            debug!(
                root_cid = %root_cid,
                attempt,
                "Busy; retrying once without spending an attempt"
            );
            crate::rt::time::sleep(retry_backoff(attempt + 1)).await;
            if !context.is_current() {
                return (FetchTaskEnd::Settled, sample);
            }
        };

        match outcome {
            FetchAttemptOutcome::Complete(root_data) => {
                if !emit_dag_ready(&event_tx, root_cid, &context, &root_data).await {
                    return (FetchTaskEnd::Settled, AttemptSample::Skipped);
                }
                return (FetchTaskEnd::Settled, sample);
            }
            FetchAttemptOutcome::Unservable => {
                error!(root_cid = %root_cid, providers = ?providers.peers(),
                    "Providers cannot serve the remaining DAG within their CAR byte limits; stopping this fetch");
                trace_stall(&context, root_cid);
                return (FetchTaskEnd::Settled, sample);
            }
            FetchAttemptOutcome::Incomplete(remaining, failures) => {
                remaining_count = remaining;
                last_failures = failures;
                trace_stall(&context, root_cid);
            }
            FetchAttemptOutcome::Deferred => {
                diagnostics.record_pending_dag_fetch_deferred_contention();
                // A reply-driven fetch (doc or branchable sync) has no
                // per-root clock to come back to it, so it retries in place
                // once the storage owner has had its backoff to finish.
                if !context.is_clock_owned() {
                    debug!(
                        root_cid = %root_cid,
                        attempt,
                        "CAR ingest coalesced behind a storage owner; retrying after a backoff"
                    );
                    continue;
                }
                debug!(
                    root_cid = %root_cid,
                    "CAR ingest coalesced behind a storage owner; deferring to the per-root clock"
                );
                trace_stall(&context, root_cid);
                return (FetchTaskEnd::Settled, sample);
            }
            FetchAttemptOutcome::ProviderBusy => {
                diagnostics.record_pending_dag_fetch_deferred_busy();
                debug!(root_cid = %root_cid, providers = ?providers.peers(),
                    "A provider shed the fetch as busy and none delivered; deferring to the per-root clock");
                trace_stall(&context, root_cid);
                return (FetchTaskEnd::Settled, sample);
            }
            FetchAttemptOutcome::Preempted => {
                debug!(
                    root_cid = %root_cid,
                    quantum_secs = CLOCK_ATTEMPT_QUANTUM.as_secs(),
                    "DAG fetch still making progress at its quantum; giving its slot back"
                );
                if context.is_clock_owned() {
                    crate::model_trace!(Preempt {
                        head: root_cid.to_string(),
                    });
                }
                return (FetchTaskEnd::Preempted, sample);
            }
        }
    }

    // A provider may disconnect after dispatch or during its bounded windows.
    // Preserve the distinction at terminal accounting: the durable root is
    // still actionable, and the existing clock will retry after reconnect.
    if no_provider_is_connected(&transport, providers.peers(), &root_cid).await {
        diagnostics.record_pending_dag_fetch_deferred_unavailable();
        debug!(
            root_cid = %root_cid,
            providers = ?providers.peers(),
            remaining_count,
            "Qualified providers disconnected during fetch; deferring to the per-root clock"
        );
        return (FetchTaskEnd::Settled, sample);
    }

    // A clock-dispatched fetch made one attempt. Its root has used up a fetch
    // budget, and is reported exhausted, once every MAX_FETCH_ATTEMPTS
    // incomplete attempts: the attempts a reply-driven fetch makes in place.
    let attempts = if context.is_clock_owned() {
        match context.record_incomplete_attempt() {
            Some(attempts) if attempts.is_multiple_of(MAX_FETCH_ATTEMPTS) => attempts,
            Some(attempts) => {
                debug!(
                    root_cid = %root_cid,
                    attempts,
                    remaining_count,
                    "DAG fetch incomplete; the per-root clock retries it after its backoff"
                );
                return (FetchTaskEnd::Settled, sample);
            }
            None => return (FetchTaskEnd::Settled, sample),
        }
    } else {
        MAX_FETCH_ATTEMPTS
    };

    diagnostics.record_pending_dag_fetch_exhausted();
    log_exhausted(
        &root_cid,
        &context,
        remaining_count,
        attempts,
        &providers,
        &last_failures,
        diagnostics.dag_fetch_logs(),
    );
    (FetchTaskEnd::Settled, sample)
}

/// What an attempt that ended with `outcome` after `elapsed` tells its root's
/// estimators.
fn attempt_sample(
    outcome: &FetchAttemptOutcome,
    elapsed: Duration,
    progressed: bool,
) -> AttemptSample {
    match outcome {
        FetchAttemptOutcome::Complete(_) => AttemptSample::Complete,
        FetchAttemptOutcome::ProviderBusy => AttemptSample::Shed { progressed },
        FetchAttemptOutcome::Preempted => AttemptSample::Preempted,
        FetchAttemptOutcome::Incomplete(..) => AttemptSample::Incomplete {
            duration: elapsed,
            fast: elapsed < FAST_REFUSAL,
            progressed,
        },
        FetchAttemptOutcome::Deferred | FetchAttemptOutcome::Unservable => AttemptSample::Skipped,
    }
}

/// Records the permits a fetch just took: a clock dispatch's attempt, or an
/// advisory pull.
fn trace_permits_taken(context: &DagFetchContext, root_cid: Cid) {
    if context.is_clock_owned() {
        crate::model_trace!(Acquire {
            head: root_cid.to_string(),
        });
    } else {
        crate::model_trace!(PullStart {
            provider: context.source_peer.as_str(),
        });
    }
}

/// Records a clock-owned attempt that ended without the DAG; its slot goes
/// back and the root is due after a backoff.
fn trace_stall(context: &DagFetchContext, root_cid: Cid) {
    if context.is_clock_owned() {
        crate::model_trace!(Stall {
            head: root_cid.to_string(),
            end: crate::model_trace::StallEnd::Backoff,
        });
    }
}

/// Return true only when the transport positively reports that none of the
/// root's qualified providers is connected. A peer-listing error is not proof
/// of unavailability, so the bounded fetch path remains available in that
/// case.
async fn no_provider_is_connected(
    transport: &DynTransport,
    providers: &[PeerId],
    root_cid: &Cid,
) -> bool {
    match transport.connected_peers().await {
        Ok(connected) => !providers
            .iter()
            .any(|provider| connected.contains(provider)),
        Err(error) => {
            debug!(
                root_cid = %root_cid,
                error = %error,
                "Could not determine provider connectivity; retaining bounded fetch behavior"
            );
            false
        }
    }
}

/// Connected peers to offer as alternate providers for a DAG fetch.
///
/// A transport lookup failure costs only rotation capability, not the fetch
/// itself, so it degrades to source-peer-only fetching — with a WARN trace,
/// because a silently empty alternates list is indistinguishable from a
/// healthy but sparsely connected node.
pub(crate) async fn connected_alternate_providers(
    transport: &DynTransport,
    root_cid: &Cid,
) -> Vec<PeerId> {
    match transport.connected_peers().await {
        Ok(peers) => peers,
        Err(e) => {
            warn!(
                root_cid = %root_cid,
                error = %e,
                "Failed to list connected peers for DAG fetch alternates; fetching from source peer only"
            );
            Vec::new()
        }
    }
}

/// One full CAR-first + selective-walk attempt over the current provider set.
async fn fetch_dag_attempt(
    transport: &DynTransport,
    blockstore: &dyn Blockstore,
    root_cid: Cid,
    context: &mut DagFetchContext,
    state: &mut ProviderFetchState<'_>,
    car_missing_watch: Option<Vec<Cid>>,
) -> FetchAttemptOutcome {
    state.providers.begin_attempt();
    state.completed_rooted_providers.clear();

    // Sender demotion removes per-CID provider advertisements. Exercise the
    // rooted authority at the announcing publisher with a cancellable,
    // bounded request (see rooted_request for what it names). This mirrors
    // Go's one per-root blockservice session.
    let rooted_wants = car_missing_watch
        .as_deref()
        .unwrap_or(std::slice::from_ref(&root_cid));
    // A missing root is usually a new head over held history, which a
    // whole-DAG CAR would re-send; the rotating fetch below asks for it with
    // the receiver's haves.
    let rooted_asked = car_missing_watch.is_some()
        && !state.providers.cannot_serve(rooted_wants)
        && context.needs_rooted_provider_discovery();
    let rooted_frontier_only_before = context.rooted_frontier_only();
    let rooted_outcome = if rooted_asked {
        poll_fetch_rooted_provider(
            &root_cid,
            rooted_wants,
            transport,
            blockstore,
            state.providers.current(),
            context,
            state.depth,
        )
        .await
    } else {
        ProviderWindowOutcome::SendFailed
    };
    let rooted_named =
        rooted_asked && !rooted_frontier_only_before && context.rooted_frontier_only();
    if rooted_outcome == ProviderWindowOutcome::Superseded {
        return FetchAttemptOutcome::Incomplete(0, FetchFailures::default());
    }
    let mut selective_frontier = if rooted_asked {
        None
    } else {
        car_missing_watch
    };
    if rooted_asked {
        record_health(
            state.health,
            context,
            state.providers.current(),
            rooted_outcome,
        );
    }
    if let ProviderWindowOutcome::SizeLimit(cid) = rooted_outcome {
        state.providers.record_size_limit(cid);
    }
    if rooted_outcome == ProviderWindowOutcome::Deferred {
        return FetchAttemptOutcome::Deferred;
    }
    if rooted_outcome == ProviderWindowOutcome::Busy {
        state.providers.rotate_past_busy(state.diagnostics);
    }
    if matches!(
        rooted_outcome,
        ProviderWindowOutcome::Complete | ProviderWindowOutcome::Partial
    ) {
        state.providers.record_progress();
        // A root-named request asked for the whole closure, not this cut:
        // the first frontier request after it starts at the initial cut.
        if !rooted_named {
            state.depth.widen();
        }
        if let Ok(Some(root_data)) = blockstore.get(&root_cid).await {
            // A failed walk leaves the frontier unknown: the selective walk
            // below reads it again and ends the attempt incomplete.
            let walk = walk_uncovered_links(
                blockstore,
                &root_data,
                state.diagnostics,
                state.walk_deadline(),
                context,
            )
            .await;
            let missing = match walk {
                Ok(WalkEnd::Preempted) => return FetchAttemptOutcome::Preempted,
                Ok(WalkEnd::Frontier(missing)) => missing,
                Err(e) => frontier_or_unknown(root_cid, Err(e), state.diagnostics),
            };
            if missing.is_empty() {
                info!(root_cid = %root_cid, doc_id = %context.doc_id, "DAG fetch complete via rooted CAR");
                return FetchAttemptOutcome::Complete(root_data);
            }
            debug!(
                root_cid = %root_cid,
                missing_count = missing.len(),
                "CAR fetch was partial, falling through to selective block fetch"
            );
            selective_frontier = Some(missing);
            if context.is_clock_owned() {
                crate::model_trace!(Progress {
                    head: root_cid.to_string(),
                });
            }
        }
    }
    if !context.is_current() {
        return FetchAttemptOutcome::Incomplete(0, FetchFailures::default());
    }

    // Fallback fetch: fetch the root block first so we can enumerate missing links.
    let root_was_missing = !matches!(blockstore.has(&root_cid).await, Ok(true));
    let rooted_before_fallback = context.rooted_frontier_only();
    let fallback = poll_fetch_blocks_rotating(
        &root_cid,
        std::slice::from_ref(&root_cid),
        transport,
        blockstore,
        state,
        context,
    )
    .await;
    let rooted_named_fallback = !rooted_before_fallback && context.rooted_frontier_only();
    match fallback {
        FetchBatchOutcome::Complete => {
            if root_was_missing {
                selective_frontier = None;
                // A root-named request asked for the whole closure, not this
                // cut: the first frontier request after it starts at the
                // initial cut.
                if !rooted_named_fallback {
                    state.depth.widen();
                }
            }
        }
        FetchBatchOutcome::Deferred => return FetchAttemptOutcome::Deferred,
        FetchBatchOutcome::ProviderBusy => return FetchAttemptOutcome::ProviderBusy,
        FetchBatchOutcome::Unservable => return FetchAttemptOutcome::Unservable,
        FetchBatchOutcome::Partial => {
            warn!(root_cid = %root_cid, "Failed to fetch root block");
            return incomplete_or_shed(state.providers, 1, FetchFailures::default());
        }
        FetchBatchOutcome::NoProgress(failures) => {
            log_no_progress_batch(&root_cid, 1, &failures, state.diagnostics.dag_fetch_logs());
            return incomplete_or_shed(state.providers, 1, failures);
        }
    }

    // Walk DAG, fetching missing blocks level by level. The walk stops as soon
    // as an iteration makes no progress (`!made_progress` below), and a
    // clock-dispatched walk that is still progressing stops at its quantum,
    // keeping what it fetched; the iteration ceiling is only a defensive
    // backstop, not a functional depth limit.
    let mut unservable = false;
    let mut attempt_failures = FetchFailures::default();
    for iteration in 0..MAX_DAG_WALK_ITERATIONS {
        if !context.is_current() {
            break;
        }
        if iteration > 0 && state.quantum_spent() {
            return FetchAttemptOutcome::Preempted;
        }
        let missing = match selective_frontier.take() {
            Some(frontier) => frontier,
            None => {
                let root_data = match blockstore.get(&root_cid).await {
                    Ok(Some(data)) => data,
                    _ => {
                        warn!(root_cid = %root_cid, "Root block disappeared from blockstore");
                        return FetchAttemptOutcome::Incomplete(1, attempt_failures);
                    }
                };

                let walk = walk_uncovered_links(
                    blockstore,
                    &root_data,
                    state.diagnostics,
                    state.walk_deadline(),
                    context,
                )
                .await;
                match walk {
                    Ok(WalkEnd::Frontier(m)) => m,
                    Ok(WalkEnd::Preempted) => return FetchAttemptOutcome::Preempted,
                    Err(e) => {
                        state.diagnostics.record_missing_link_walk_error();
                        warn!(root_cid = %root_cid, error = %e, "find_all_missing_links failed");
                        return FetchAttemptOutcome::Incomplete(0, attempt_failures);
                    }
                }
            }
        };

        if missing.is_empty() {
            break;
        }

        debug!(
            root_cid = %root_cid,
            iteration = iteration,
            missing_count = missing.len(),
            "Fetching missing DAG blocks via selective block fetch"
        );

        let mut made_progress = false;
        let mut rooted_named = false;
        for batch in missing.chunks(SELECTIVE_FETCH_BATCH_SIZE) {
            if !context.is_current() {
                break;
            }
            if made_progress && state.quantum_spent() {
                return FetchAttemptOutcome::Preempted;
            }
            let rooted_frontier_only_before = context.rooted_frontier_only();
            let batch_outcome =
                poll_fetch_blocks_rotating(&root_cid, batch, transport, blockstore, state, context)
                    .await;
            rooted_named = !rooted_frontier_only_before && context.rooted_frontier_only();
            match batch_outcome {
                FetchBatchOutcome::Complete => {
                    made_progress = true;
                }
                FetchBatchOutcome::Partial => {
                    made_progress = true;
                    debug!(
                        root_cid = %root_cid,
                        requested_count = batch.len(),
                        "Selective block batch made partial progress; continuing DAG walk"
                    );
                }
                FetchBatchOutcome::NoProgress(failures) => {
                    log_no_progress_batch(
                        &root_cid,
                        batch.len(),
                        &failures,
                        state.diagnostics.dag_fetch_logs(),
                    );
                    attempt_failures.merge(&failures);
                }
                FetchBatchOutcome::Deferred => return FetchAttemptOutcome::Deferred,
                FetchBatchOutcome::ProviderBusy => return FetchAttemptOutcome::ProviderBusy,
                FetchBatchOutcome::Unservable => unservable = true,
            }
        }
        if !made_progress {
            break;
        }
        // A root-named request asked for the whole closure, not this cut: the
        // first frontier request after it starts at the initial cut. If a
        // later batch already ran at the current cut, the cut widens for the
        // next iteration.
        if !rooted_named {
            state.depth.widen();
        }
    }

    // Verify DAG is complete. A fetch that was superseded while its issued
    // response was draining still completes if that response held everything
    // it was missing; its root is then recorded as a have for the next fetch
    // of the document instead of being requested again.
    let root_data = match blockstore.get(&root_cid).await {
        Ok(Some(data)) => data,
        _ => return FetchAttemptOutcome::Incomplete(1, attempt_failures),
    };
    let walk = walk_uncovered_links(
        blockstore,
        &root_data,
        state.diagnostics,
        state.walk_deadline(),
        context,
    )
    .await;
    let remaining = match walk {
        Ok(WalkEnd::Frontier(remaining)) => remaining,
        Ok(WalkEnd::Preempted) => return FetchAttemptOutcome::Preempted,
        Err(e) => {
            frontier_or_unknown(root_cid, Err(e), state.diagnostics);
            return FetchAttemptOutcome::Incomplete(1, attempt_failures);
        }
    };

    if remaining.is_empty() {
        info!(root_cid = %root_cid, doc_id = %context.doc_id, "DAG fetch complete");
        FetchAttemptOutcome::Complete(root_data)
    } else if !context.is_current() {
        FetchAttemptOutcome::Incomplete(0, FetchFailures::default())
    } else if unservable {
        FetchAttemptOutcome::Unservable
    } else {
        incomplete_or_shed(state.providers, remaining.len(), attempt_failures)
    }
}

/// The stored root and its missing links, if the local walk completed.
async fn local_missing_links(
    blockstore: &dyn Blockstore,
    root_cid: &Cid,
    diagnostics: &SyncDiagnostics,
    context: &DagFetchContext,
) -> Option<(bytes::Bytes, Option<Vec<Cid>>)> {
    let root_data = blockstore.get(root_cid).await.ok().flatten()?;
    let missing = match walk_uncovered_links(blockstore, &root_data, diagnostics, None, context)
        .await
    {
        Ok(WalkEnd::Frontier(missing)) => Some(missing),
        Ok(WalkEnd::Preempted) => unreachable!("a walk without a deadline cannot preempt"),
        Err(error) => {
            diagnostics.record_missing_link_walk_error();
            warn!(root_cid = %root_cid, error = %error, "Local DAG walk failed; asking for the whole root");
            None
        }
    };
    Some((root_data, missing))
}

async fn walk_uncovered_links(
    blockstore: &dyn Blockstore,
    root_data: &[u8],
    diagnostics: &SyncDiagnostics,
    deadline: Option<Instant>,
    context: &DagFetchContext,
) -> crate::Result<WalkEnd> {
    let walk = walk_missing_links(blockstore, root_data, diagnostics, deadline).await?;
    let Some(receiver) = context.checkpoint_receiver() else {
        return Ok(walk);
    };
    let WalkEnd::Frontier(mut missing) = walk else {
        return Ok(WalkEnd::Preempted);
    };
    if missing.is_empty() {
        return Ok(WalkEnd::Frontier(missing));
    }
    let Ok(block) = defra_core::Block::from_dag_cbor(root_data) else {
        return Ok(WalkEnd::Frontier(missing));
    };
    let defra_core::CrdtDelta::Collection(collection) = block.delta else {
        return Ok(WalkEnd::Frontier(missing));
    };

    let mut covered = RapidHashSet::new();
    for chunk in missing.chunks(SELECTIVE_FETCH_BATCH_SIZE) {
        if deadline.is_some_and(|end| Instant::now() >= end) {
            return Ok(WalkEnd::Preempted);
        }
        covered.extend(
            receiver
                .compacted_collection_links(&collection.collection_version_id, chunk)
                .await?,
        );
    }
    missing.retain(|cid| !covered.contains(cid));
    Ok(WalkEnd::Frontier(missing))
}

/// What this node names as held for a root it holds without its whole
/// history. Walking the spine down from the root, a merged composite or one
/// of `haves` is a have, where the missing history meets what is held here;
/// every other held composite, the root first, is present, with the held
/// blocks of its own update. A provider then walks through the present
/// blocks without sending them, and leaves out the haves' closures.
///
/// Stops at [`MAX_PRESENT_CIDS`]: a longer held, unmerged chain is sent again
/// below the cap.
async fn held_below_root(
    blockstore: &dyn Blockstore,
    root_cid: Cid,
    root_data: &[u8],
    haves: &[Cid],
) -> HeldCids {
    let mut held = HeldCids::default();
    let mut seen: rapidhash::RapidHashSet<Cid> = haves.iter().copied().collect();
    seen.insert(root_cid);
    let mut spine = vec![(root_cid, root_data.to_vec())];
    while let Some((cid, data)) = spine.pop() {
        let Ok(block) = defra_core::Block::from_dag_cbor(&data) else {
            continue;
        };
        if !matches!(block.delta, defra_core::CrdtDelta::Composite(_)) {
            continue;
        }
        held.present.push(cid);
        let heads = block.heads.unwrap_or_default();
        let mut update: Vec<Cid> = extract_links(&data)
            .into_iter()
            .filter(|link| !heads.contains(link))
            .collect();
        while let Some(link) = update.pop() {
            if held.present.len() >= MAX_PRESENT_CIDS || !seen.insert(link) {
                continue;
            }
            if let Ok(Some(data)) = blockstore.get(&link).await {
                held.present.push(link);
                let link_heads = defra_core::Block::from_dag_cbor(&data)
                    .ok()
                    .and_then(|block| block.heads)
                    .unwrap_or_default();
                update.extend(
                    extract_links(&data)
                        .into_iter()
                        .filter(|cid| !link_heads.contains(cid)),
                );
            }
        }
        for head in heads {
            if !seen.insert(head) {
                continue;
            }
            if matches!(blockstore.is_merged(&head).await, Ok(true)) {
                held.haves.push(head);
            } else if held.present.len() < MAX_PRESENT_CIDS {
                if let Ok(Some(data)) = blockstore.get(&head).await {
                    spine.push((head, data.to_vec()));
                }
            }
        }
    }
    // Supplied haves come first under the cap, so a handed root is not
    // dropped for a walk-found merged head.
    let mut named = Vec::with_capacity(MAX_HAVE_CIDS);
    for have in haves.iter().chain(held.haves.iter()) {
        if named.len() >= MAX_HAVE_CIDS {
            break;
        }
        if !named.contains(have) {
            named.push(*have);
        }
    }
    held.haves = named;
    held.present.truncate(MAX_PRESENT_CIDS);
    held
}

/// A shed attempt with no delivery proves saturation, not an unfetchable DAG:
/// a busy hub's alternates often do not hold a fresh write yet and answer empty.
/// A batch that every provider shed releases as busy directly, without this.
fn incomplete_or_shed(
    providers: &ProviderRotation,
    remaining: usize,
    failures: FetchFailures,
) -> FetchAttemptOutcome {
    if providers.attempt_was_shed() {
        FetchAttemptOutcome::ProviderBusy
    } else {
        FetchAttemptOutcome::Incomplete(remaining, failures)
    }
}

async fn emit_dag_ready(
    event_tx: &mpsc::Sender<SyncEvent>,
    root_cid: Cid,
    context: &DagFetchContext,
    root_data: &[u8],
) -> bool {
    let mut context = context.clone();
    // A clock-owned root is due again after a backoff when this returns false;
    // any other caller has no later dispatch, so the lookup retries here.
    let attempts = if context.is_clock_owned() {
        1
    } else {
        MAX_FETCH_ATTEMPTS
    };
    let mut attempt = 1;
    while let Err(error) = context.resolve_collection_from_block(root_data).await {
        if attempt >= attempts {
            warn!(%root_cid, %error, attempt, "Failed to resolve DocSync DAG collection; withholding this head");
            return false;
        }
        attempt += 1;
        debug!(%root_cid, %error, attempt, "Retrying DocSync DAG collection lookup");
        crate::rt::time::sleep(retry_backoff(attempt)).await;
    }
    if event_tx
        .clone()
        .send(context.into_dag_ready(root_cid))
        .await
        .is_err()
    {
        warn!(
            root_cid = %root_cid,
            "Failed to emit DagReady after DAG fetch"
        );
    }
    true
}

async fn count_missing(blockstore: &dyn Blockstore, cids: &[Cid]) -> usize {
    let mut remaining = 0usize;
    for cid in cids {
        if !matches!(blockstore.has(cid).await, Ok(true)) {
            remaining += 1;
        }
    }
    remaining
}

/// Exercise one authenticated provider's rooted CAR authority with the
/// missing frontier already known from the local root, asking for what
/// [`rooted_request`] names; the frontier measures progress. The query is
/// cancellable and bounded, so an unavailable provider cannot retain a
/// transport task or monopolize the receiver fetch owner.
async fn poll_fetch_rooted_provider(
    root_cid: &Cid,
    watch_cids: &[Cid],
    transport: &DynTransport,
    blockstore: &dyn Blockstore,
    source_peer: &PeerId,
    context: &mut DagFetchContext,
    depth: ClosureDepth,
) -> ProviderWindowOutcome {
    let mut initially_missing = 0usize;
    for cid in watch_cids {
        if !matches!(blockstore.has(cid).await, Ok(true)) {
            initially_missing += 1;
        }
    }
    if initially_missing == 0 {
        return ProviderWindowOutcome::Complete;
    }
    if !context.is_current() {
        return ProviderWindowOutcome::Superseded;
    }
    let request = rooted_request(blockstore, root_cid, watch_cids, context, depth).await;
    let (wants, depth, named_root) = (request.wants, request.depth, request.named_root);
    if !context.is_current() {
        return ProviderWindowOutcome::Superseded;
    }
    let query_id = match transport
        .sync_blocks_within(
            *root_cid,
            vec![source_peer.clone()],
            wants,
            depth.get(),
            context.held(),
        )
        .await
    {
        Ok(query_id) => query_id,
        Err(error) => {
            debug!(root_cid = %root_cid, source_peer = %source_peer, error = %error, "Rooted CAR request failed before dispatch");
            return ProviderWindowOutcome::SendFailed;
        }
    };
    let mut completion = context.track_block_sync(query_id);
    let completion_is_observable = completion.is_some();
    let start = Instant::now();
    let timeout = BLOCK_SYNC_COMPLETION_WATCHDOG;
    let mut outcome = ProviderWindowOutcome::Stalled;
    let mut transport_complete = false;
    let mut ended_early = None;
    let mut deferred = false;
    let mut size_limit = None;
    // A response whose request was already sent is drained even after the
    // pending root is superseded: its blocks are what the next root of the
    // document would otherwise ask for again. The window outcome is reported
    // as superseded below, so no fallback request is issued.
    while start.elapsed() < timeout {
        let mut remaining = 0usize;
        for cid in watch_cids {
            if !matches!(blockstore.has(cid).await, Ok(true)) {
                remaining += 1;
            }
        }
        if remaining == 0 {
            outcome = ProviderWindowOutcome::Complete;
            // Every CID requested by this selective CAR is durable locally.
            // There is no remaining response payload needed by this owner;
            // reaping the query here also makes an early transport-completion
            // notification harmless. Partial responses still drain below.
            break;
        }
        if remaining < initially_missing {
            outcome = ProviderWindowOutcome::Partial;
            // A CAR response is a stream.  Seeing its first useful block is
            // progress, not completion: cancelling here truncates the rooted
            // response and leaves the newly discovered frontier unavailable
            // from the only authoritative publisher.  Production contexts
            // carry the transport completion tracker, so let that response
            // drain.  Direct unit transports without completion events retain
            // the blockstore-only fallback.
            if !completion_is_observable {
                break;
            }
        }
        if transport_complete {
            break;
        }
        if let Some(receiver) = completion.as_mut() {
            futures::select! {
                result = (&mut *receiver).fuse() => {
                    let fetch_completion =
                        result.unwrap_or(FetchCompletion::Failure(FetchFailureCause::Error));
                    completion = None;
                    transport_complete = true;
                    match fetch_completion {
                        FetchCompletion::Success => {}
                        FetchCompletion::Failure(cause) => {
                            ended_early = Some(failure_outcome(cause, start.elapsed()));
                            break;
                        }
                        FetchCompletion::ProviderBusy => {
                            ended_early = Some(ProviderWindowOutcome::Busy);
                            break;
                        }
                        FetchCompletion::Deferred => {
                            deferred = true;
                            break;
                        }
                        FetchCompletion::SizeLimit(cid) => {
                            size_limit = Some(cid);
                            break;
                        }
                    }
                }
                _ = crate::rt::time::sleep(Duration::from_millis(100)).fuse() => {}
            }
        } else {
            crate::rt::time::sleep(Duration::from_millis(100)).await;
        }
    }
    context.cancel_block_sync_tracking(query_id);
    if let Err(error) = transport.cancel_sync(query_id).await {
        debug!(root_cid = %root_cid, query_id = query_id.0, error = %error, "Failed to cancel rooted CAR query");
    }
    let observed = outcome;
    let outcome = if !context.is_current() && observed != ProviderWindowOutcome::Complete {
        ProviderWindowOutcome::Superseded
    } else {
        window_outcome(observed, ended_early, deferred, size_limit)
    };
    if named_root
        && matches!(
            outcome,
            ProviderWindowOutcome::Complete | ProviderWindowOutcome::Partial
        )
    {
        context.set_rooted_frontier_only();
    }
    outcome
}

/// Fetch one batch of exact blocks, rotating to the next provider whenever
/// the current one yields nothing within the fetch window.
///
/// `stall_budget` caps the stalled (timed-out) provider windows one attempt
/// may burn across all of its batches; once it reaches zero, stalled batches
/// fail fast without issuing further transport queries.
struct ProviderFetchState<'a> {
    providers: &'a mut ProviderRotation,
    stall_budget: usize,
    free_refusals: usize,
    health: &'a ProviderHealth,
    diagnostics: &'a SyncDiagnostics,
    depth: ClosureDepth,
    /// When a clock-dispatched attempt that keeps making progress gives its
    /// slot back (`CLOCK_ATTEMPT_QUANTUM` from its start).
    quantum_ends: Option<crate::rt::time::Instant>,
    restored_checkpoints: RapidHashSet<(Cid, Cid)>,
    completed_rooted_providers: RapidHashSet<PeerId>,
}

impl<'a> ProviderFetchState<'a> {
    /// One full rotation's worth of empty windows per attempt. Productive
    /// windows (any block arrived) never consume it, so a large DAG that is
    /// actually transferring is unbounded, while a dead provider set costs at
    /// most providers × BLOCK_SYNC_COMPLETION_WATCHDOG of stalled waiting per
    /// attempt regardless of how many batches the missing frontier spans.
    fn new(
        providers: &'a mut ProviderRotation,
        health: &'a ProviderHealth,
        diagnostics: &'a SyncDiagnostics,
    ) -> Self {
        Self {
            stall_budget: providers.len(),
            free_refusals: MAX_FREE_REFUSALS,
            depth: ClosureDepth::initial(),
            providers,
            health,
            diagnostics,
            quantum_ends: None,
            restored_checkpoints: RapidHashSet::new(),
            completed_rooted_providers: RapidHashSet::new(),
        }
    }

    /// Bound a clock-dispatched attempt by `CLOCK_ATTEMPT_QUANTUM`.
    fn with_quantum(mut self, clock_owned: bool) -> Self {
        self.quantum_ends =
            clock_owned.then(|| crate::rt::time::Instant::now() + CLOCK_ATTEMPT_QUANTUM);
        self
    }

    /// The deadline a walk may stop at: the quantum, once this attempt has
    /// fetched a block. Before that a walk runs whole, so every dispatch does
    /// at least one complete walk and one productive window, and a DAG whose
    /// walk outlasts the quantum still converges.
    fn walk_deadline(&self) -> Option<crate::rt::time::Instant> {
        self.quantum_ends
            .filter(|_| self.providers.attempt_progressed())
    }

    fn quantum_spent(&self) -> bool {
        self.quantum_ends
            .is_some_and(|end| crate::rt::time::Instant::now() >= end)
    }
}

/// Only the announcing peer claimed to hold the root, so only its fast failure
/// reads as load; an alternate may not hold a just-published root yet. A busy
/// reply is explicit load from any provider, so it cools whoever sent it.
fn record_health(
    health: &ProviderHealth,
    context: &DagFetchContext,
    provider: &PeerId,
    outcome: ProviderWindowOutcome,
) {
    match outcome {
        ProviderWindowOutcome::Complete | ProviderWindowOutcome::Partial => {
            health.record_productive(provider);
        }
        ProviderWindowOutcome::FailedFast(_) | ProviderWindowOutcome::SendFailed
            if *provider == context.source_peer =>
        {
            health.record_fast_failure(provider, Instant::now());
        }
        ProviderWindowOutcome::Busy => health.record_fast_failure(provider, Instant::now()),
        _ => {}
    }
}

async fn recover_checkpoint(
    root: &Cid,
    missing: &Cid,
    cut: &Cid,
    transport: &DynTransport,
    blockstore: &dyn Blockstore,
    provider: &PeerId,
    context: &DagFetchContext,
) -> crate::Result<bool> {
    let Some(receiver) = context.checkpoint_receiver() else {
        return Ok(false);
    };
    if !context.is_current() {
        return Ok(false);
    }
    let Some(root_data) = blockstore
        .get(root)
        .await
        .map_err(crate::Error::from_blockstore)?
    else {
        return Ok(false);
    };
    let Ok(root_block) = defra_core::Block::from_dag_cbor(&root_data) else {
        return Ok(false);
    };
    let Some(version) = root_block.delta.collection_version_id() else {
        return Ok(false);
    };
    let reachable = crate::sync::car_authorization::RootedAuthorizationProgress::new()
        .walk(blockstore, *root, std::iter::once(*cut).collect())
        .await?;
    if !reachable.contains(cut) {
        return Ok(false);
    }
    let doc_id = match &root_block.delta {
        defra_core::CrdtDelta::Collection(_) if context.doc_id.is_empty() => {
            let Some(doc_id) = receiver.checkpoint_document(missing, cut, version).await? else {
                return Ok(false);
            };
            doc_id
        }
        defra_core::CrdtDelta::Composite(_) | defra_core::CrdtDelta::Collection(_)
            if !context.doc_id.is_empty() =>
        {
            context.doc_id.clone()
        }
        _ => return Ok(false),
    };
    let Some(heads) = receiver
        .checkpoint_heads(missing, cut, &doc_id, version)
        .await?
    else {
        return Ok(false);
    };
    let outcome = poll_fetch_blocks(
        cut,
        &heads,
        transport,
        blockstore,
        provider,
        &mut context.clone(),
        ClosureDepth::EXACT,
    )
    .await;
    if outcome != ProviderWindowOutcome::Complete || !context.is_current() {
        return Ok(false);
    }
    receiver
        .install_checkpoint(missing, cut, &doc_id, version)
        .await
}

async fn poll_fetch_blocks_rotating(
    root_cid: &Cid,
    cids: &[Cid],
    transport: &DynTransport,
    blockstore: &dyn Blockstore,
    state: &mut ProviderFetchState<'_>,
    context: &mut DagFetchContext,
) -> FetchBatchOutcome {
    let mut missing = Vec::new();
    for cid in cids {
        if !matches!(blockstore.has(cid).await, Ok(true)) {
            missing.push(*cid);
        }
    }
    if missing.is_empty() {
        return FetchBatchOutcome::Complete;
    }
    let mut unservable = 0;
    let mut failures = FetchFailures::default();
    let mut busy = 0;
    for _ in 0..state.providers.len() {
        if state.providers.cannot_serve(&missing) {
            unservable += 1;
            failures.record(state.providers.current(), WindowFailure::Unservable);
            state.providers.advance();
            continue;
        }
        if state.providers.current_is_busy() {
            busy += 1;
            failures.record(state.providers.current(), WindowFailure::Busy);
            state.providers.advance();
            continue;
        }
        if state.stall_budget == 0 {
            debug!(
                root_cid = %root_cid,
                requested_count = cids.len(),
                "Attempt stall budget exhausted, failing batch without fetching"
            );
            failures.budget_exhausted += 1;
            return FetchBatchOutcome::NoProgress(failures);
        }
        let provider = state.providers.current().clone();
        let mut completed_reply = state.completed_rooted_providers.remove(&provider);
        let outcome = poll_fetch_blocks_with_reply(
            root_cid,
            cids,
            transport,
            blockstore,
            &provider,
            context,
            state.depth,
            &mut completed_reply,
        )
        .await;
        if completed_reply {
            state.completed_rooted_providers.insert(provider.clone());
        }
        if let ProviderWindowOutcome::Failed(FetchFailureCause::CheckpointRequired {
            missing,
            cut,
        })
        | ProviderWindowOutcome::FailedFast(FetchFailureCause::CheckpointRequired {
            missing,
            cut,
        }) = outcome
        {
            if state.restored_checkpoints.len() < MAX_CHECKPOINT_RESTORES_PER_ATTEMPT
                && !state.restored_checkpoints.contains(&(missing, cut))
            {
                match recover_checkpoint(
                    root_cid, &missing, &cut, transport, blockstore, &provider, context,
                )
                .await
                {
                    Ok(true) => {
                        state.restored_checkpoints.insert((missing, cut));
                        state.providers.record_progress();
                        return FetchBatchOutcome::Partial;
                    }
                    Ok(false) => {}
                    Err(error) => {
                        debug!(%missing, %cut, %provider, %error, "Checkpoint restore failed")
                    }
                }
            }
        }
        record_health(state.health, context, &provider, outcome);
        match outcome {
            ProviderWindowOutcome::Complete => {
                state.providers.record_progress();
                return FetchBatchOutcome::Complete;
            }
            ProviderWindowOutcome::Partial => {
                state.providers.record_progress();
                return FetchBatchOutcome::Partial;
            }
            ProviderWindowOutcome::Superseded => {
                failures.record(&provider, WindowFailure::Superseded);
                debug!(
                    root_cid = %root_cid,
                    provider = %provider,
                    requested_count = cids.len(),
                    "DAG fetch superseded; stopping batch provider rotation"
                );
                return FetchBatchOutcome::NoProgress(failures);
            }
            window @ (ProviderWindowOutcome::Stalled
            | ProviderWindowOutcome::Failed(_)
            | ProviderWindowOutcome::FailedFast(_)) => {
                if matches!(window, ProviderWindowOutcome::FailedFast(_)) && state.free_refusals > 0
                {
                    state.free_refusals -= 1;
                } else {
                    state.stall_budget -= 1;
                }
                state.providers.advance();
                state.diagnostics.record_provider_rotation();
                let failure = match window {
                    ProviderWindowOutcome::Failed(cause)
                    | ProviderWindowOutcome::FailedFast(cause) => WindowFailure::from(cause),
                    _ => WindowFailure::TimedOut,
                };
                failures.record(&provider, failure);
                debug!(
                    root_cid = %root_cid,
                    provider = %provider,
                    outcome = ?failure,
                    requested_count = cids.len(),
                    "No blocks from provider within its fetch window, rotating to next provider"
                );
            }
            ProviderWindowOutcome::SendFailed => {
                state.providers.advance();
                state.diagnostics.record_provider_rotation();
                failures.record(&provider, WindowFailure::SendFailed);
            }
            ProviderWindowOutcome::Busy => {
                state.providers.rotate_past_busy(state.diagnostics);
                busy += 1;
                failures.record(&provider, WindowFailure::Busy);
                debug!(
                    root_cid = %root_cid,
                    provider = %provider,
                    requested_count = cids.len(),
                    "Provider shed the fetch as busy, rotating to next provider"
                );
            }
            ProviderWindowOutcome::Deferred => return FetchBatchOutcome::Deferred,
            ProviderWindowOutcome::SizeLimit(cid) => {
                state.providers.record_size_limit(cid);
                state.providers.advance();
                state.diagnostics.record_provider_rotation();
                unservable += 1;
                failures.record(&provider, WindowFailure::Unservable);
            }
        }
    }
    let remaining = count_missing(blockstore, &missing).await;
    if remaining == 0 {
        FetchBatchOutcome::Complete
    } else if remaining < missing.len() {
        FetchBatchOutcome::Partial
    } else if unservable == state.providers.len() {
        FetchBatchOutcome::Unservable
    } else if busy > 0 && busy + unservable == state.providers.len() {
        FetchBatchOutcome::ProviderBusy
    } else {
        FetchBatchOutcome::NoProgress(failures)
    }
}

/// Fetch one batch of exact blocks via the transport's block-sync path.
///
/// The issued transport query is always reaped via `cancel_sync` before this
/// returns, so no query outlives its poll window: a stalled provider's
/// transport work cannot pile up behind rotation, keep consuming connections
/// after the fetch's limiter permit is released, or deliver blocks after the
/// fetch has terminally failed.
async fn poll_fetch_blocks(
    root_cid: &Cid,
    cids: &[Cid],
    transport: &DynTransport,
    blockstore: &dyn Blockstore,
    source_peer: &PeerId,
    context: &mut DagFetchContext,
    depth: ClosureDepth,
) -> ProviderWindowOutcome {
    poll_fetch_blocks_with_reply(
        root_cid,
        cids,
        transport,
        blockstore,
        source_peer,
        context,
        depth,
        &mut false,
    )
    .await
}

#[allow(clippy::too_many_arguments)]
async fn poll_fetch_blocks_with_reply(
    root_cid: &Cid,
    cids: &[Cid],
    transport: &DynTransport,
    blockstore: &dyn Blockstore,
    source_peer: &PeerId,
    context: &mut DagFetchContext,
    depth: ClosureDepth,
    completed_reply: &mut bool,
) -> ProviderWindowOutcome {
    let mut missing = Vec::new();
    for cid in cids {
        if matches!(blockstore.has(cid).await, Ok(true)) {
            continue;
        }
        missing.push(*cid);
    }

    if missing.is_empty() {
        return ProviderWindowOutcome::Complete;
    }
    if !context.is_current() {
        return ProviderWindowOutcome::Superseded;
    }

    let root_missing_before = !matches!(blockstore.has(root_cid).await, Ok(true));
    let exact_gap =
        *completed_reply && context.checkpoint_receiver().is_some() && !missing.contains(root_cid);
    *completed_reply = false;
    let (wants, depth, named_root) = if depth == ClosureDepth::EXACT || exact_gap {
        (missing.clone(), ClosureDepth::EXACT, false)
    } else {
        let request = rooted_request(blockstore, root_cid, &missing, context, depth).await;
        (request.wants, request.depth, request.named_root)
    };
    let haves = if depth == ClosureDepth::EXACT {
        HeldCids::default()
    } else {
        context.held()
    };
    let names_gap = wants == missing;
    let whole_rooted_reply = wants == [*root_cid]
        && depth == ClosureDepth::whole()
        && context.checkpoint_receiver().is_some();
    if !context.is_current() {
        return ProviderWindowOutcome::Superseded;
    }
    let query_id = match transport
        .sync_blocks_within(
            *root_cid,
            vec![source_peer.clone()],
            wants,
            depth.get(),
            haves,
        )
        .await
    {
        Ok(query_id) => query_id,
        Err(e) => {
            warn!(
                root_cid = %root_cid,
                requested_count = missing.len(),
                error = %e,
                "selective block fetch failed"
            );
            return ProviderWindowOutcome::SendFailed;
        }
    };
    let mut completion = context.track_block_sync(query_id);
    let completion_is_observable = completion.is_some();
    let mut landing_deadline: Option<Instant> = None;
    let mut deferred = false;
    let mut size_limit = None;

    let timeout = BLOCK_SYNC_COMPLETION_WATCHDOG;
    let start = Instant::now();
    let mut outcome = ProviderWindowOutcome::Stalled;
    let mut ended_early = None;
    // Once Success has been seen the landing deadline, not the watchdog,
    // bounds the loop: a completion that arrives in the watchdog's last
    // moments must still get the whole grace for its blocks to land. A
    // superseded root likewise drains its issued query so the blocks the
    // provider already sent are stored once, not requested again by the next
    // root of the document.
    while landing_deadline.is_some() || start.elapsed() < timeout {
        let mut remaining = 0usize;
        for cid in &missing {
            if !matches!(blockstore.has(cid).await, Ok(true)) {
                remaining += 1;
            }
        }
        if remaining == 0 {
            outcome = ProviderWindowOutcome::Complete;
            // Exact-CID recovery is complete once every requested block is
            // durable. Partial responses continue waiting for transport
            // completion so cancellation cannot truncate useful payload.
            if !whole_rooted_reply
                || !completion_is_observable
                || landing_deadline.is_some_and(|deadline| Instant::now() >= deadline)
            {
                break;
            }
        } else if remaining < missing.len() {
            outcome = ProviderWindowOutcome::Partial;
            // Do not abort a productive selective CAR stream after its first
            // block.  Its remaining requested blocks are still in flight.
            if !completion_is_observable {
                break;
            }
        }
        if landing_deadline.is_some_and(|deadline| Instant::now() >= deadline) {
            break;
        }
        if let Some(receiver) = completion.as_mut() {
            futures::select! {
                result = (&mut *receiver).fuse() => {
                    let fetch_completion =
                        result.unwrap_or(FetchCompletion::Failure(FetchFailureCause::Error));
                    completion = None;
                    match fetch_completion {
                        FetchCompletion::Success => {
                            let completed = Instant::now();
                            landing_deadline = Some(if transport.block_sync_success_is_durable() {
                                completed
                            } else {
                                completed + SUCCESS_LANDING_GRACE
                            });
                        }
                        FetchCompletion::Failure(cause) => {
                            ended_early = Some(failure_outcome(cause, start.elapsed()));
                            break;
                        }
                        FetchCompletion::ProviderBusy => {
                            ended_early = Some(ProviderWindowOutcome::Busy);
                            break;
                        }
                        FetchCompletion::Deferred => {
                            deferred = true;
                            break;
                        }
                        FetchCompletion::SizeLimit(cid) => {
                            size_limit = Some(cid);
                            break;
                        }
                    }
                }
                _ = crate::rt::time::sleep(Duration::from_millis(100)).fuse() => {}
            }
        } else {
            crate::rt::time::sleep(Duration::from_millis(100)).await;
        }
    }

    context.cancel_block_sync_tracking(query_id);
    if let Err(e) = transport.cancel_sync(query_id).await {
        debug!(
            root_cid = %root_cid,
            query_id = query_id.0,
            error = %e,
            "Failed to cancel block-sync query after poll window"
        );
    }
    let observed = outcome;
    let outcome = if !context.is_current() && observed != ProviderWindowOutcome::Complete {
        ProviderWindowOutcome::Superseded
    } else {
        window_outcome(observed, ended_early, deferred, size_limit)
    };
    if named_root
        && matches!(
            outcome,
            ProviderWindowOutcome::Complete | ProviderWindowOutcome::Partial
        )
    {
        context.set_rooted_frontier_only();
    }
    // A compacted root reply can deliver the root while leaving its pruned
    // history behind. Remember only that this rooted request made the root
    // land; a fetch whose root was already held keeps the ordinary rooted path
    // instead of probing each remaining layer at depth zero.
    *completed_reply = whole_rooted_reply
        && root_missing_before
        && matches!(
            outcome,
            ProviderWindowOutcome::Complete
                | ProviderWindowOutcome::Partial
                | ProviderWindowOutcome::Stalled
        )
        && matches!(blockstore.has(root_cid).await, Ok(true));
    // Notices certify explicitly wanted CIDs. Probe a remaining gap only
    // after a rooted reply that landed the missing root, not on every
    // verifier-enabled fetch.
    if *completed_reply
        && outcome == ProviderWindowOutcome::Stalled
        && landing_deadline.is_some()
        && !names_gap
        && depth != ClosureDepth::EXACT
        && context.checkpoint_receiver().is_some()
        && context.is_current()
    {
        return Box::pin(poll_fetch_blocks_with_reply(
            root_cid,
            &missing,
            transport,
            blockstore,
            source_peer,
            context,
            ClosureDepth::EXACT,
            completed_reply,
        ))
        .await;
    }
    outcome
}

/// A failure after `FAST_REFUSAL` (a response or connect timeout) stays
/// `Failed` and spends stall budget: free refusals are capped on the assumption
/// that each costs at most `FAST_REFUSAL`, so a slower one must spend budget to
/// keep the attempt bounded.
fn failure_outcome(cause: FetchFailureCause, elapsed: Duration) -> ProviderWindowOutcome {
    if elapsed < FAST_REFUSAL {
        ProviderWindowOutcome::FailedFast(cause)
    } else {
        ProviderWindowOutcome::Failed(cause)
    }
}

/// A window that ended before its watchdog (`ended_early`) reports why, unless
/// a size limit or deferral already explains it or a block arrived.
fn window_outcome(
    observed: ProviderWindowOutcome,
    ended_early: Option<ProviderWindowOutcome>,
    deferred: bool,
    size_limit: Option<Cid>,
) -> ProviderWindowOutcome {
    if let Some(cid) = size_limit {
        ProviderWindowOutcome::SizeLimit(cid)
    } else if deferred {
        ProviderWindowOutcome::Deferred
    } else if observed == ProviderWindowOutcome::Stalled {
        ended_early.unwrap_or(observed)
    } else {
        observed
    }
}

#[cfg(test)]
#[path = "dag_fetcher_tests.rs"]
mod tests;
