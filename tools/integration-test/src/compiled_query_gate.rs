//! A compiled-query gate a scenario starts its node with: it holds the first round of
//! compiled-query jobs on the blocking thread that runs it until the job task begins stopping,
//! then lets it run and lets every later round through.
//!
//! The gate waits for the job task's stop rather than letting the test release the round: a round
//! a test released would prove nothing about what the stop waits for. The wait also ends at the
//! gate deadline, so a test must distinguish a stop release from a timeout. Only a stop that waits
//! for the round starts that wait, so with that wait reverted the held round keeps the
//! compiled-query runtime, and with it the cache directory's lock, past the node's shutdown until
//! the deadline.

use defra_node::{CompiledQueryGate, CompiledQueryGateWait, QueryGateStop};
use regolith::sync::Event;

#[derive(Default)]
pub struct TestCompiledQueryGate {
    /// Set once a round reached the gate, holding the runtime and its cache directory's lock.
    pub held: Event,
    /// Set once the held round was let go and its jobs may run.
    let_go: Event,
    /// Set once the held round's jobs have run. Separate from `let_go`: letting the round go and
    /// running it are two steps on the same thread, so only this proves the round ran.
    ran: Event,
}

impl TestCompiledQueryGate {
    /// Whether the round the gate held was let go: the stop it waited for ended its wait.
    pub fn let_go(&self) -> bool {
        self.let_go.is_set()
    }

    /// Whether the round the gate held ran its jobs.
    pub fn ran(&self) -> bool {
        self.ran.is_set()
    }
}

impl CompiledQueryGate for TestCompiledQueryGate {
    fn enter<'gate>(
        &'gate self,
        stop: Option<QueryGateStop<'gate>>,
    ) -> CompiledQueryGateWait<'gate> {
        Box::pin(async move {
            if self.let_go.is_set() {
                return;
            }
            self.held.set();
            // A database with no pool runs its rounds on its own task; the gate then holds nothing
            // a stop waits for, and runs at once.
            if let Some(stop) = stop {
                stop.begun().await;
            }
            self.let_go.set();
        })
    }

    fn ran(&self) {
        self.ran.set();
    }
}
