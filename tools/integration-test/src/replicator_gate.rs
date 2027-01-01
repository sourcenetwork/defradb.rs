//! Holds one replicator add or removal between its durable write and its live
//! apply, so a scenario can run the other change in that window.

use std::sync::atomic::{AtomicBool, AtomicU8, Ordering};

use defra_node::{ReplicatorChange, ReplicatorChangeGate, ReplicatorChangeWait};
use regolith::sync::Event;

const NONE: u8 = 0;
const ADD: u8 = 1;
const REMOVE: u8 = 2;

fn code(change: ReplicatorChange) -> u8 {
    match change {
        ReplicatorChange::Add => ADD,
        ReplicatorChange::Remove => REMOVE,
    }
}

/// Holds the first change of the armed kind; every other change passes. One
/// hold per node.
#[derive(Default)]
pub struct TestReplicatorGate {
    armed: AtomicU8,
    holding: AtomicBool,
    pub entered: Event,
    /// Set once the held removal's live apply finished.
    pub applied: Event,
    released: Event,
}

impl TestReplicatorGate {
    /// Hold the next change of this kind.
    pub fn arm(&self, change: ReplicatorChange) {
        self.armed.store(code(change), Ordering::SeqCst);
    }

    pub fn release(&self) {
        self.released.set();
    }
}

impl ReplicatorChangeGate for TestReplicatorGate {
    fn between_disk_and_live(&self, change: ReplicatorChange) -> ReplicatorChangeWait<'_> {
        Box::pin(async move {
            let held = self
                .armed
                .compare_exchange(code(change), NONE, Ordering::SeqCst, Ordering::SeqCst)
                .is_ok();
            if held {
                self.holding
                    .store(change == ReplicatorChange::Remove, Ordering::SeqCst);
                self.entered.set();
                self.released.wait().await;
            }
        })
    }

    fn after_live(&self, change: ReplicatorChange) {
        if change == ReplicatorChange::Remove && self.holding.swap(false, Ordering::SeqCst) {
            self.applied.set();
        }
    }
}
