//! A hook a compiled-query round passes on the blocking thread that runs it, so a test can hold a
//! round in flight while the node stops.
//!
//! A gate can wait for the job task's stop to begin rather than being released by the test itself:
//! a round a test released would prove nothing about what the stop waits for. The wait also ends
//! at its deadline, so a test must distinguish a stop release from a timeout. Until the stop or the
//! deadline, removing the stop's wait for the round leaves the held round holding the runtime, and
//! with it the cache directory's lock, past the node's shutdown.

use std::future::Future;
#[cfg(not(target_family = "wasm"))]
use std::path::Path;
use std::pin::Pin;
#[cfg(not(target_family = "wasm"))]
use std::sync::atomic::{AtomicBool, Ordering};
#[cfg(not(target_family = "wasm"))]
use std::sync::{Arc, Weak};

#[cfg(not(target_family = "wasm"))]
use sagax::{FileOps, OsFileOps};

use super::job_task::Rounds;

/// What [`CompiledQueryGate`]'s waits return: done when the round, or the write, may go on.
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

    /// Called on the blocking thread each time a job writes to the cache's files, while the job
    /// holds them, so a close of the cache is refused until this is done. `closing` completes once
    /// the database begins to close. Never called for a cache kept in memory, for a database without
    /// a pool, during the recovery drain, or in a browser.
    fn writing<'gate>(
        &'gate self,
        closing: regolith::sync::EventWait<'gate>,
    ) -> CompiledQueryGateWait<'gate> {
        drop(closing);
        Box::pin(std::future::ready(()))
    }
}

/// The operating system's file calls, with each write held at a gate first.
#[cfg(not(target_family = "wasm"))]
pub(super) struct GatedFiles {
    pub(super) gate: Arc<dyn CompiledQueryGate>,
    pub(super) database: Weak<crate::DB>,
    /// Set once the recovery drain, which `start` awaits, is over: no write is held before it.
    pub(super) armed: AtomicBool,
    /// How long a write waits at a gate that nothing releases.
    pub(super) limit: std::time::Duration,
}

#[cfg(not(target_family = "wasm"))]
impl FileOps for GatedFiles {
    fn create_preallocated(&self, path: &Path, size: u64) -> sagax::Result<()> {
        OsFileOps.create_preallocated(path, size)
    }

    fn write_at(&self, path: &Path, offset: u64, data: &[u8]) -> sagax::Result<()> {
        let database = self
            .armed
            .load(Ordering::Acquire)
            .then(|| self.database.upgrade());
        if let Some(Some(database)) = database {
            // A gate nothing released in time is let go: the write runs anyway.
            let _ = workers::block_on_timeout(self.gate.writing(database.closing()), self.limit);
        }
        OsFileOps.write_at(path, offset, data)
    }

    fn sync_file(&self, path: &Path) -> sagax::Result<()> {
        OsFileOps.sync_file(path)
    }

    fn read_at(&self, path: &Path, offset: u64, len: usize) -> sagax::Result<Vec<u8>> {
        OsFileOps.read_at(path, offset, len)
    }

    fn file_len(&self, path: &Path) -> sagax::Result<u64> {
        OsFileOps.file_len(path)
    }

    fn remove_file(&self, path: &Path) -> sagax::Result<()> {
        OsFileOps.remove_file(path)
    }
}
