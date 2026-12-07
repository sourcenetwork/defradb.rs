//! How many deferred embeddings wait, when a failed one is asked again, and
//! the cap past which new async writes are refused
//! (`proofs/tla/AsyncEmbeddings.tla`).

use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

/// Deferred embeddings a node holds or reserves before it refuses new async
/// writes. The cap bounds what an absent provider can make a node keep: the
/// log's disk (a record is a few hundred bytes, plus the earlier vector when
/// an update deferred one) and the time it takes to drain once the provider
/// answers again (a pass asks for at most 256 records, so 10,000 settle in
/// about forty passes). A writer that outruns a provider by that many
/// documents hears about it instead of filling the disk.
pub const DEFAULT_PENDING_EMBEDDING_CAP: usize = 10_000;

/// The retry levels: a record that failed `n` times waits at level `n`,
/// and from the last level on every retry waits the last level's delay.
pub(crate) const RETRY_LEVELS: u8 = 8;

/// The delay after a first failure; each level doubles it, so the delays
/// run 1, 2, 4, ... 128 seconds.
const FIRST_DELAY: Duration = Duration::from_secs(1);

/// The level a record that failed `failures` times waits at.
pub(crate) fn retry_level(failures: u32) -> u8 {
    failures.clamp(1, u32::from(RETRY_LEVELS)) as u8
}

/// How long a record that failed `failures` times waits before it is asked
/// again.
pub(crate) fn retry_delay(failures: u32) -> Duration {
    FIRST_DELAY * (1u32 << (retry_level(failures) - 1))
}

/// Whether a record that may be asked again from `not_before` is due at
/// `now`, both in microseconds of the drain's clock. A time further ahead
/// than the longest delay was read on another clock (a restart begins the
/// monotonic clock again), so it is due rather than stuck.
pub(crate) fn is_due(not_before: u64, now: u64) -> bool {
    let longest = retry_delay(u32::from(RETRY_LEVELS)).as_micros() as u64;
    not_before <= now || not_before > now.saturating_add(longest)
}

/// What the deferred embedding backlog holds and did, since the node opened.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct EmbeddingBacklog {
    /// Records waiting for a provider answer, retries included.
    pub pending: u64,
    /// The cap past which new async writes are refused.
    pub cap: u64,
    /// Async writes refused because the backlog was at its cap.
    pub refused: u64,
    /// Records put back to wait out a retry delay after a failure.
    pub retried: u64,
}

/// The backlog's counters. `pending` includes records an admitted write has
/// reserved and records already in the log; a drain pass takes off the records
/// it settled once its own commit lands. A reservation that does not commit is
/// released, so the count stays exact across retries, savepoint rollbacks and
/// the gap between a write's commit and its post-commit callback.
#[derive(Debug, Default)]
pub(crate) struct Backlog {
    pending: AtomicU64,
    refused: AtomicU64,
    retried: AtomicU64,
}

/// An async write would take the backlog past its cap.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Full {
    pub cap: usize,
}

impl Backlog {
    /// Reserves room for `adding` records, or refuses the write when the
    /// backlog would pass `cap`. The reservation is part of `pending` until
    /// the write commits or its [`crate::search::async_embedding::EmbeddingRequests::reserve`]
    /// guard is dropped.
    pub(crate) fn admit(&self, adding: usize, cap: usize) -> Result<(), Full> {
        let adding = adding as u64;
        let mut pending = self.pending.load(Ordering::Acquire);
        loop {
            let Some(next) = pending.checked_add(adding) else {
                self.refused.fetch_add(1, Ordering::Relaxed);
                return Err(Full { cap });
            };
            if next > cap as u64 {
                self.refused.fetch_add(1, Ordering::Relaxed);
                return Err(Full { cap });
            }
            match self.pending.compare_exchange_weak(
                pending,
                next,
                Ordering::AcqRel,
                Ordering::Acquire,
            ) {
                Ok(_) => return Ok(()),
                Err(actual) => pending = actual,
            }
        }
    }

    /// An admitted write ended without committing, so its reservation leaves
    /// the backlog.
    pub(crate) fn cancelled(&self, count: usize) {
        let _ = self
            .pending
            .try_update(Ordering::AcqRel, Ordering::Acquire, |pending| {
                Some(pending.saturating_sub(count as u64))
            });
    }

    /// A drain pass settled `count` records and put `retried` back.
    pub(crate) fn drained(&self, count: usize, retried: usize) {
        let _ = self
            .pending
            .try_update(Ordering::AcqRel, Ordering::Acquire, |pending| {
                Some(pending.saturating_sub(count as u64))
            });
        self.retried.fetch_add(retried as u64, Ordering::Relaxed);
    }

    /// The log holds `count` records, as an open counted them.
    pub(crate) fn counted(&self, count: usize) {
        self.pending.store(count as u64, Ordering::Release);
    }

    pub(crate) fn snapshot(&self, cap: usize) -> EmbeddingBacklog {
        EmbeddingBacklog {
            pending: self.pending.load(Ordering::Acquire),
            cap: cap as u64,
            refused: self.refused.load(Ordering::Relaxed),
            retried: self.retried.load(Ordering::Relaxed),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_failure_doubles_the_delay_up_to_the_last_level() {
        let delays: Vec<u64> = (1..=10).map(|n| retry_delay(n).as_secs()).collect();
        assert_eq!(delays, vec![1, 2, 4, 8, 16, 32, 64, 128, 128, 128]);
        assert_eq!(retry_level(0), 1);
        assert_eq!(retry_level(9), RETRY_LEVELS);
    }

    #[test]
    fn a_record_is_due_at_its_time_or_when_its_time_is_out_of_reach() {
        assert!(!is_due(2_000_000, 1_000_000));
        assert!(is_due(2_000_000, 2_000_000));
        assert!(is_due(500_000_000, 1_000_000));
    }

    #[test]
    fn reservations_take_room_and_a_cancelled_one_gives_it_back() {
        let backlog = Backlog::default();
        backlog.admit(2, 3).unwrap();
        assert_eq!(backlog.admit(1, 3), Ok(()));
        assert_eq!(backlog.admit(2, 3), Err(Full { cap: 3 }));
        backlog.cancelled(2);
        backlog.drained(1, 0);
        assert_eq!(backlog.admit(2, 3), Ok(()));
        backlog.cancelled(2);
        let snapshot = backlog.snapshot(3);
        assert_eq!((snapshot.pending, snapshot.refused), (0, 1));
    }
}
