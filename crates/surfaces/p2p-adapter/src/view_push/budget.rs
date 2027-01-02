//! The sender queue's byte budget: completed builds' versions, by their
//! blocks' CIDs, wait for the sender only while the bytes they hold fit, so a
//! burst of builds cannot grow the queue past it (`defra.view.sync.push`).

use std::sync::atomic::{AtomicUsize, Ordering};

use db::WrittenVersions;

/// How many bytes of versions may wait for the sender at once.
pub(super) const QUEUE_BYTES: usize = 64 * 1024 * 1024;

/// The bytes waiting for the sender, against a limit.
pub(super) struct QueueBudget {
    used: AtomicUsize,
    limit: usize,
}

impl QueueBudget {
    pub(super) const fn new(limit: usize) -> Self {
        Self {
            used: AtomicUsize::new(0),
            limit,
        }
    }

    /// Takes `size` bytes of the budget, if they fit. A build larger than
    /// the whole budget still goes when nothing else waits, so it is sent
    /// rather than never.
    pub(super) fn try_reserve(&self, size: usize) -> bool {
        self.used
            .try_update(Ordering::AcqRel, Ordering::Acquire, |used| {
                let fits = used.saturating_add(size) <= self.limit || used == 0;
                fits.then(|| used.saturating_add(size))
            })
            .is_ok()
    }

    /// The bytes waiting for the sender or being sent now.
    pub(super) fn used(&self) -> usize {
        self.used.load(Ordering::Acquire)
    }

    /// Gives back `size` bytes once their build has been sent or dropped.
    pub(super) fn release(&self, size: usize) {
        self.used.fetch_sub(size, Ordering::AcqRel);
    }
}

/// The bytes a completed build's versions hold while they wait.
pub(super) fn queued_size(written: &WrittenVersions) -> usize {
    written
        .versions
        .iter()
        .map(|version| size_of_val(version) + size_of_val(&*version.items))
        .sum::<usize>()
        .max(1)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_budget_holds_bytes_not_builds() {
        let budget = QueueBudget::new(10);
        assert!(budget.try_reserve(6));
        assert!(!budget.try_reserve(6), "12 bytes do not fit in 10");
        assert!(budget.try_reserve(4));
        budget.release(6);
        assert!(budget.try_reserve(6));
    }

    #[test]
    fn a_build_larger_than_the_budget_goes_alone() {
        let budget = QueueBudget::new(10);
        assert!(budget.try_reserve(25));
        assert!(!budget.try_reserve(1));
        budget.release(25);
        assert!(budget.try_reserve(1));
    }
}
