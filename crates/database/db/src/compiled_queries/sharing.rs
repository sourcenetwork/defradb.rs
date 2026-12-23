//! The two ends a node's compiled queries hand the network edge to share query shapes with
//! peers: an outbox of shape messages to publish and an inbox of messages heard.
//!
//! Invariants: both are bounded and a full one drops the message and counts it; the inbox is
//! taken one plan per round and only after every local job ran, so a peer's shape never delays a
//! local query's job; nothing here waits on a runtime.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use query::sagax_bridge::sharing::decode_shared_plan;
use query::sagax_bridge::SagaxRuntime;
use regolith::sync::{ArrayQueue, BoundedReceiver, Notify};

use super::job_task::Rounds;

/// How many shape messages the outbox and the inbox each hold.
pub const SHARING_CAPACITY: usize = 64;

/// Registers every collection the database has with a runtime.
pub(super) type Registrar = Arc<dyn Fn(&SagaxRuntime) + Send + Sync>;

/// Where messages from peers wait for the job task.
#[derive(Clone)]
pub struct PeerInbox {
    runtime: Arc<SagaxRuntime>,
    register: Registrar,
    plans: Arc<ArrayQueue<Vec<u8>>>,
    wake: Arc<Notify>,
}

impl PeerInbox {
    /// An inbox that wakes `wake` for each plan it keeps and counts its drops on `runtime`.
    pub fn new(runtime: Arc<SagaxRuntime>, wake: Arc<Notify>) -> Self {
        Self::registering(runtime, wake, Arc::new(|_| {}))
    }

    pub(super) fn registering(
        runtime: Arc<SagaxRuntime>,
        wake: Arc<Notify>,
        register: Registrar,
    ) -> Self {
        Self {
            runtime,
            register,
            plans: Arc::new(ArrayQueue::new(SHARING_CAPACITY)),
            wake,
        }
    }

    /// Keeps the plan in `message` for the job task; a message that is not a plan or finds the
    /// inbox full is dropped and counted.
    pub fn offer(&self, message: &[u8]) -> bool {
        let Some(plan) = decode_shared_plan(message) else {
            self.runtime.count_refused();
            return false;
        };
        if self.plans.push(plan.to_vec()).is_err() {
            self.runtime.count_refused();
            return false;
        }
        self.wake.notify_one();
        true
    }

    /// Prepares at most one waiting plan; `false` when none waits.
    pub fn accept_next(&self) -> bool {
        let Some(plan) = self.plans.pop() else {
            return false;
        };
        (self.register)(&self.runtime);
        match self.runtime.accept_peer_plan(&plan) {
            Ok(true) => self.runtime.count_received(),
            Ok(false) => {}
            Err(error) => {
                tracing::debug!(%error, "dropped a query shape a peer told");
                self.runtime.count_refused();
            }
        }
        true
    }

    /// Runs every local job, then prepares at most one waiting plan; `false` when none waited.
    pub fn round(&self) -> bool {
        self.runtime.drain_all_jobs();
        self.accept_next()
    }

    /// [`round`](Self::round) that takes no job once `rounds` is stopping; one taken just before
    /// still runs.
    pub(super) fn round_until_stopped(&self, rounds: &Rounds) -> bool {
        while !rounds.stopping() && self.runtime.run_job() {}
        !rounds.stopping() && self.accept_next()
    }
}

/// Outbound shared query shapes waiting for the network edge to publish.
///
/// Dropping this handle closes the share sink immediately so subsequent
/// compiled shapes are counted as unsent instead of buffered.
pub struct SharingOutbox {
    rx: BoundedReceiver<Vec<u8>>,
    open: Arc<AtomicBool>,
}

impl SharingOutbox {
    pub(super) fn new(rx: BoundedReceiver<Vec<u8>>, open: Arc<AtomicBool>) -> Self {
        Self { rx, open }
    }

    /// Waits for the next shape message; `None` once every sender is gone and
    /// the channel is empty.
    pub async fn recv(&mut self) -> Option<Vec<u8>> {
        self.rx.recv_async().await
    }
}

impl Drop for SharingOutbox {
    fn drop(&mut self) {
        self.open.store(false, Ordering::Release);
    }
}

/// What the network edge takes to share query shapes: messages to publish and the inbox to
/// offer messages heard to.
pub struct SharingEnds {
    /// Messages to publish on the sharing topic.
    pub outbox: SharingOutbox,
    /// Where messages heard go.
    pub inbox: PeerInbox,
    pub(super) runtime: Arc<SagaxRuntime>,
}

impl SharingEnds {
    /// Counts one message published.
    pub fn published(&self) {
        self.runtime.count_shared();
    }

    /// Counts one message that could not be published.
    pub fn publish_failed(&self) {
        self.runtime.count_unsent();
    }
}
