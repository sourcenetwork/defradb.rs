//! The stop side of the job task: the pass a round of jobs carries and the handle a shutdown
//! stops and waits on.
//!
//! Invariants, modelled by `proofs/tla/CompiledQueryShutdown.tla`: a round carries the one pass
//! from before it is queued, because a queued round already holds the runtime, and a shutdown
//! gets the pass only when no round has it; a round lets go of the runtime before it gives the
//! pass back; a shutdown waits for the task to end before it asks for the pass; a round checks
//! the stop flag before each job and takes none once it is set, so at most the one job it took
//! just before starts after a stop.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use regolith::sync::{OwnedSemaphorePermit, Semaphore};

/// What the job task and its rounds share: the stop flag and the one pass.
pub(super) struct Rounds {
    stopping: AtomicBool,
    pass: Arc<Semaphore>,
}

impl Rounds {
    pub(super) fn new() -> Arc<Self> {
        Arc::new(Self {
            stopping: AtomicBool::new(false),
            pass: Arc::new(Semaphore::new(1)),
        })
    }

    pub(super) fn stopping(&self) -> bool {
        self.stopping.load(Ordering::Acquire)
    }

    fn stop(&self) {
        self.stopping.store(true, Ordering::Release);
    }

    pub(super) fn running(&self) -> bool {
        self.pass.available_permits() == 0
    }

    pub(super) async fn pass(&self) -> OwnedSemaphorePermit {
        self.pass.acquire_owned(1).await
    }
}

/// The task that runs a database's compiled-query jobs.
pub struct JobTask {
    task: crate::Background,
    rounds: Arc<Rounds>,
}

impl JobTask {
    pub(super) fn new(task: crate::Background, rounds: Arc<Rounds>) -> Self {
        Self { task, rounds }
    }

    /// Stops the task at its next poll and tells a running round to take no further job.
    pub fn abort(&self) {
        self.rounds.stop();
        self.task.abort();
    }

    /// Completes once the task ended and no round holds the store open.
    pub async fn ended(self) -> crate::Result<()> {
        let outcome = self.task.await;
        drop(self.rounds.pass().await);
        outcome
    }
}
