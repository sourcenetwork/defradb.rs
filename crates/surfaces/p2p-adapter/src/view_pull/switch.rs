//! The pull loop of a view-only peer's switch (`defra.view.sync.view_only.switch`,
//! `proofs/tla/ViewSwitch.tla`'s edge loop): one loop per view at the network
//! edge (single-flight), which follows the switch `h/vg/` names as running,
//! asks the connected peers for the definition it switches to, and completes
//! the switch once a serving peer's whole answer is admitted or superseded.
//! An attempt that finds no serving peer, or does not complete, waits a
//! jittered backoff capped at 10 minutes, keeping what it admitted; a start or
//! a join of the switch ends the wait at once. The switch has no deadline.
//! While this node's own definitions refuse the view, no peer is asked: the
//! switch lists why and waits until that changes
//! (`proofs/tla/ViewSwitchRefusal.tla`).

use std::hash::BuildHasher;
use std::sync::Arc;
use std::time::Duration;

use db::{RunningSwitch, ViewSwitchDriver};
use p2p::rt::Notify;
use p2p::transport::PeerId;
use rapidhash::fast::RandomState;
use regolith::sync::{HopscotchMap, Notified};
use views::eligibility::SyncRefusal;

use super::ViewPuller;
use crate::P2PResult;

/// The first backoff after an attempt that does not complete.
const FIRST_BACKOFF: Duration = Duration::from_millis(250);

/// The longest backoff between attempts.
const MAX_BACKOFF: Duration = Duration::from_secs(600);

/// How long one attempt may take with one peer.
const PEER_ATTEMPT_LIMIT: Duration = Duration::from_secs(120);

/// Runs the pull loops of this node's switches on the network edge.
#[derive(Clone)]
pub struct SwitchPull {
    puller: Arc<ViewPuller>,
    edge: edge::Edge,
    loops: Arc<HopscotchMap<u32, Arc<Notify>, RandomState>>,
    /// Told after each commit that may have changed this node's definitions.
    definitions: Arc<Notify>,
}

impl SwitchPull {
    /// The switch loops of `puller`'s node, run on `edge`.
    pub fn new(puller: Arc<ViewPuller>, edge: edge::Edge) -> Self {
        Self {
            puller,
            edge,
            loops: Arc::new(HopscotchMap::with_hasher(RandomState::new())),
            definitions: Arc::new(Notify::new()),
        }
    }

    fn wake(&self, view: u32) {
        if let Some(wake) = self.loops.get(&view) {
            wake.notify_one();
            return;
        }
        let wake = Arc::new(Notify::new());
        if let Some(running) = self.loops.insert_if_absent(view, Arc::clone(&wake)) {
            running.notify_one();
            return;
        }
        let pull = self.clone();
        self.edge
            .spawn_service(async move { pull.run(view, wake).await })
            .detach();
    }

    /// The loop of the view `view`, until no switch of it runs.
    async fn run(self, view: u32, wake: Arc<Notify>) {
        let mut state = LoopState::default();
        loop {
            // Made before the round looks at the definitions, so it hears of
            // every change the round did not see.
            let changed = self.definitions.notified();
            let switch = match self.puller.running_switch(view).await {
                Ok(switch) => switch,
                Err(error) => {
                    tracing::warn!(view, %error, "could not read a view's switch");
                    state.backoff(&self.edge, &wake).await;
                    continue;
                }
            };
            let Some(switch) = switch else {
                if let Some(collection_id) = state.collection_id.take() {
                    telemetry::set_view_switch_pending(&collection_id, false);
                }
                if self.stop(view, &wake).await {
                    return;
                }
                continue;
            };
            if state.generation != Some(switch.generation) {
                state = LoopState {
                    generation: Some(switch.generation),
                    ..LoopState::default()
                };
            }
            state.collection_id = Some(switch.collection_id.clone());
            telemetry::set_view_switch_pending(&switch.collection_id, true);
            let refusal = match self.refusal(&switch).await {
                Ok(refusal) => refusal,
                Err(error) => {
                    tracing::warn!(view, %error, "could not read whether a view's switch is refused");
                    state.backoff(&self.edge, &wake).await;
                    continue;
                }
            };
            if refusal.is_none() {
                if state.refusal.is_some() {
                    state.backoffs = 0;
                }
                telemetry::record_view_switch_attempt(&switch.collection_id);
                match Box::pin(self.attempt(&switch, &mut state)).await {
                    Ok(true) => continue,
                    Ok(false) => {}
                    Err(error) => {
                        tracing::debug!(view, %error, "a view switch attempt failed");
                    }
                }
            }
            state.refusal = refusal;
            self.wait(&switch, &mut state, &wake, changed).await;
        }
    }

    /// Why this node's definitions refuse the view `switch` is of, if they
    /// do, which it then lists (`defra.view.sync.view_only.switch_status`).
    async fn refusal(&self, switch: &RunningSwitch) -> P2PResult<Option<SyncRefusal>> {
        let refusal = self.puller.switch_refusal(switch.clone()).await?;
        if let Some(refusal) = &refusal {
            let reason = views::switch_status::refused(&switch.definition, refusal);
            self.puller
                .set_switch_status(switch.clone(), reason, 0)
                .await?;
        }
        Ok(refusal)
    }

    /// Waits out the backoff after a round of `switch`, or until it is
    /// started or joined again. A commit that may have changed definitions,
    /// which `changed` hears of, ends the wait only when it changed whether
    /// the view is refused or which switch runs, so an unrelated one costs no
    /// pull and does not lengthen the backoff.
    async fn wait(
        &self,
        switch: &RunningSwitch,
        state: &mut LoopState,
        wake: &Notify,
        mut changed: Notified<'_>,
    ) {
        let seen = state.refusal.clone();
        let mut rest = std::pin::pin!(state.backoff(&self.edge, wake));
        loop {
            let over = futures_lite::future::or(
                async {
                    rest.as_mut().await;
                    true
                },
                async {
                    changed.await;
                    false
                },
            )
            .await;
            if over {
                return;
            }
            changed = self.definitions.notified();
            if !self.unchanged(switch, seen.as_ref()).await {
                return;
            }
        }
    }

    /// Whether `switch` still runs and is refused, or not, as `seen` says.
    async fn unchanged(&self, switch: &RunningSwitch, seen: Option<&SyncRefusal>) -> bool {
        let running = self.puller.running_switch(switch.view).await;
        let refusal = self.puller.switch_refusal(switch.clone()).await;
        matches!(running, Ok(Some(running)) if running.generation == switch.generation)
            && matches!(refusal, Ok(refusal) if refusal.as_ref() == seen)
    }

    /// Ends the loop of `view`, unless a switch started meanwhile and no
    /// other loop took it: then this loop goes on.
    async fn stop(&self, view: u32, wake: &Arc<Notify>) -> bool {
        self.loops.remove(&view);
        match self.puller.running_switch(view).await {
            Ok(Some(_)) => self
                .loops
                .insert_if_absent(view, Arc::clone(wake))
                .is_some(),
            _ => true,
        }
    }

    /// One attempt: the connected peers in turn, the one that failed last
    /// asked last, until one completes the switch. Returns whether it
    /// completed, or the switch no longer runs.
    async fn attempt(&self, switch: &RunningSwitch, state: &mut LoopState) -> P2PResult<bool> {
        let mut peers = self.puller.connected_peers().await?;
        if let Some(failed) = &state.failed {
            if let Some(index) = peers.iter().position(|peer| peer == failed) {
                let failed = peers.remove(index);
                peers.push(failed);
            }
        }
        let mut served = None;
        for peer in peers {
            let pull = self
                .edge
                .timeout(
                    PEER_ATTEMPT_LIMIT,
                    self.puller.pull_switch(&peer, switch, PEER_ATTEMPT_LIMIT),
                )
                .await;
            let pull = match pull {
                Ok(Ok(pull)) => pull,
                Ok(Err(error)) => {
                    tracing::debug!(%peer, view = switch.view, %error, "view switch pull failed");
                    state.failed = Some(peer);
                    continue;
                }
                Err(_) => {
                    state.failed = Some(peer);
                    continue;
                }
            };
            if !pull.served {
                continue;
            }
            if pull.complete {
                return self
                    .puller
                    .complete_switch(switch.clone())
                    .await
                    .map(|_| true);
            }
            state.failed = Some(peer.clone());
            served = Some((peer, pull));
        }
        let (reason, pending) = match &served {
            None => (
                views::switch_status::waiting_for_peer(&switch.definition),
                0,
            ),
            Some((peer, pull)) => {
                let settled = pull.settled.min(pull.count);
                let reason = views::switch_status::pulling(&switch.definition, settled, pull.count);
                let reason = match pull.invalid {
                    Some(cid) => views::switch_status::with_invalid_block(
                        &reason,
                        &cid.to_string(),
                        &peer.to_string(),
                    ),
                    None => reason,
                };
                (reason, pull.count - settled)
            }
        };
        self.puller
            .set_switch_status(switch.clone(), reason, pending)
            .await?;
        Ok(false)
    }
}

impl ViewSwitchDriver for SwitchPull {
    fn switch_started(&self, view: u32) {
        self.wake(view);
    }

    fn definitions_changed(&self) {
        self.definitions.notify_waiters();
    }
}

/// What one view's loop keeps between attempts of one switch.
#[derive(Default)]
struct LoopState {
    /// The view's collection ID, which its metrics are labelled by.
    collection_id: Option<String>,
    /// The generation the switch fills.
    generation: Option<u64>,
    /// How many backoffs in a row this switch has waited.
    backoffs: u32,
    /// The peer that failed last, asked last next time.
    failed: Option<PeerId>,
    /// Why this node's definitions refused the view in the last round.
    refusal: Option<SyncRefusal>,
}

impl LoopState {
    /// Waits a jittered backoff, doubling from [`FIRST_BACKOFF`] up to
    /// [`MAX_BACKOFF`], or until the switch is started or joined again.
    async fn backoff(&mut self, edge: &edge::Edge, wake: &Notify) {
        let doubled = FIRST_BACKOFF.saturating_mul(1 << self.backoffs.min(16));
        let base = doubled.min(MAX_BACKOFF);
        self.backoffs = self.backoffs.saturating_add(1);
        let jitter = RandomState::new().hash_one(self.backoffs) % 1000;
        let delay = (base / 2 + base.mul_f64(jitter as f64 / 2000.0)).min(MAX_BACKOFF);
        futures_lite::future::or(edge.sleep(delay), wake.notified()).await;
    }
}
