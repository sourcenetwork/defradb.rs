//! A point between a replicator change's durable write and its live apply,
//! where an embedder (a test) can hold the change while another one runs.

use std::future::Future;
use std::pin::Pin;

/// Which replicator change reached the gate.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReplicatorChange {
    /// An add whose install is stored and whose live record is not set yet.
    Add,
    /// A removal whose record is narrowed or deleted on disk and whose live
    /// record is not changed yet.
    Remove,
}

/// The wait a change passes at the gate.
pub type ReplicatorChangeWait<'gate> = Pin<Box<dyn Future<Output = ()> + Send + 'gate>>;

/// Passed by every add and removal after its durable write and before its
/// live apply.
pub trait ReplicatorChangeGate: Send + Sync {
    fn between_disk_and_live(&self, change: ReplicatorChange) -> ReplicatorChangeWait<'_>;

    /// Passed by every removal once its live apply finished, whether or not
    /// its caller still waits for it.
    fn after_live(&self, _change: ReplicatorChange) {}
}
