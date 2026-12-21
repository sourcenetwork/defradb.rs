//! A hook a compiled-query round passes on the blocking thread that runs it, so a test can hold a
//! round in flight while the node stops.
//!
//! A gate can wait for the job task's stop to begin rather than being released by the test itself:
//! a round a test released would prove nothing about what the stop waits for. The wait also ends
//! at its deadline, so a test must distinguish a stop release from a timeout. Until the stop or the
//! deadline, removing the stop's wait for the round leaves the held round holding the runtime, and
//! with it the cache directory's lock, past the node's shutdown.

use std::future::Future;
use std::pin::Pin;

use super::job_task::Rounds;

/// What [`CompiledQueryGate::enter`] returns: done when the round may run.
pub type CompiledQueryGateWait<'gate> = Pin<Box<dyn Future<Output = ()> + Send + 'gate>>;

/// The stop a gated round waits for, as far as the gate may see it: the job task's, which lets go
/// of a held round once it begins stopping.
#[derive(Clone, Copy, Debug)]
pub struct QueryGateStop<'stop>(&'stop Rounds);

impl<'stop> QueryGateStop<'stop> {
    /// Only a round with a blocking thread is handed a stop: a browser's round runs at once.
    #[cfg_attr(target_family = "wasm", allow(dead_code))]
    pub(super) fn new(rounds: &'stop Rounds) -> Self {
        Self(rounds)
    }

    /// Completes once the job task begins stopping.
    pub fn begun(self) -> impl Future<Output = ()> + Send + 'stop {
        self.0.stop_begun()
    }
}

/// Holds each round before it runs its jobs, on the blocking thread that runs it. A test hook, as
/// [`IndexBuildGate`](crate::index::build_gate::IndexBuildGate) holds an index backfill; a database
/// with none runs every round at once, and so does every pooled round of a browser, which has no
/// blocking thread to hold.
///
/// The round holds the runtime, and through it the cache directory's lock, while it waits, so a
/// gate that waits for [`QueryGateStop::begun`] holds a round in flight until the stop that waits
/// for it starts or the gate deadline expires, without a sleep.
pub trait CompiledQueryGate: Send + Sync {
    /// Called before a round runs: with `stop`, the job task's stop, which the round waits for; with
    /// `None`, a round a stop does not wait for, which the gate must not hold. Never called for a
    /// browser's pooled round; a browser database with no pool calls it with `None`.
    fn enter<'gate>(
        &'gate self,
        stop: Option<QueryGateStop<'gate>>,
    ) -> CompiledQueryGateWait<'gate>;

    /// Called on the same thread once the round's jobs have run, and only for a round that was
    /// given to [`enter`](Self::enter). A gate that held the round can tell it finished only here,
    /// never at `enter`: letting the round go and running it are two steps, so a check that read
    /// `enter` alone could pass before the round ran.
    fn ran(&self) {}
}
