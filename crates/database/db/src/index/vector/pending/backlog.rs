//! Per-index pending-write counts for deferred vector indexes.

use std::sync::atomic::{AtomicU64, AtomicU8, Ordering};
use std::sync::Arc;

use rapidhash::fast::RandomState;
use regolith::sync::HopscotchMap;

#[derive(Debug, Default)]
pub struct Backlog {
    stored: AtomicU64,
    reserved: AtomicU64,
    count_state: AtomicU8,
}

const COUNT_UNSTARTED: u8 = 0;
const COUNTING: u8 = 1;
const COUNTED: u8 = 2;

pub(crate) struct FirstCount<'a> {
    backlog: &'a Backlog,
    complete: bool,
}

pub(crate) enum FirstCountClaim<'a> {
    Claimed(FirstCount<'a>),
    Initializing,
    Ready,
}

impl FirstCount<'_> {
    pub(crate) fn complete(mut self) {
        self.complete = true;
        self.backlog.count_state.store(COUNTED, Ordering::Release);
    }
}

impl Drop for FirstCount<'_> {
    fn drop(&mut self) {
        if !self.complete {
            self.backlog
                .count_state
                .store(COUNT_UNSTARTED, Ordering::Release);
        }
    }
}

impl Backlog {
    pub fn pending(&self) -> u64 {
        self.stored
            .load(Ordering::Relaxed)
            .saturating_add(self.reserved.load(Ordering::Relaxed))
    }

    pub(crate) fn add_stored(&self, writes: u64) {
        self.stored.fetch_add(writes, Ordering::Relaxed);
    }

    pub(crate) fn observe_stored(&self, stored: u64) {
        self.stored.fetch_max(stored, Ordering::Relaxed);
    }

    pub(crate) fn reserve(&self, writes: u64) {
        self.reserved.fetch_add(writes, Ordering::Relaxed);
    }

    pub(crate) fn try_reserve(&self, limit: u64) -> bool {
        loop {
            let reserved = self.reserved.load(Ordering::Relaxed);
            if self.stored.load(Ordering::Relaxed).saturating_add(reserved) >= limit {
                return false;
            }
            if self
                .reserved
                .compare_exchange_weak(
                    reserved,
                    reserved.saturating_add(1),
                    Ordering::Relaxed,
                    Ordering::Relaxed,
                )
                .is_ok()
            {
                return true;
            }
        }
    }

    pub(crate) fn commit_reserved(&self, writes: u64) {
        self.add_stored(writes);
        self.sub_reserved(writes);
    }

    pub(crate) fn abort_reserved(&self, writes: u64) {
        self.sub_reserved(writes);
    }

    fn sub_reserved(&self, writes: u64) {
        let _ = self
            .reserved
            .try_update(Ordering::Relaxed, Ordering::Relaxed, |reserved| {
                Some(reserved.saturating_sub(writes))
            });
    }

    pub(crate) fn sub(&self, writes: u64) {
        let _ = self
            .stored
            .try_update(Ordering::Relaxed, Ordering::Relaxed, |pending| {
                Some(pending.saturating_sub(writes))
            });
    }

    pub(crate) fn first_count(&self) -> FirstCountClaim<'_> {
        match self.count_state.compare_exchange(
            COUNT_UNSTARTED,
            COUNTING,
            Ordering::Acquire,
            Ordering::Acquire,
        ) {
            Ok(_) => FirstCountClaim::Claimed(FirstCount {
                backlog: self,
                complete: false,
            }),
            Err(COUNTING) => FirstCountClaim::Initializing,
            Err(_) => FirstCountClaim::Ready,
        }
    }
}

pub struct Backlogs {
    by_index: HopscotchMap<(u32, u32), Arc<Backlog>, RandomState>,
}

impl Default for Backlogs {
    fn default() -> Self {
        Self {
            by_index: HopscotchMap::with_hasher(RandomState::default()),
        }
    }
}

impl Backlogs {
    pub fn get(&self, collection_short_id: u32, index_id: u32) -> Arc<Backlog> {
        let key = (collection_short_id, index_id);
        self.by_index
            .get(&key)
            .unwrap_or_else(|| self.by_index.get_or_insert(key, Arc::default()))
    }

    pub fn forget(&self, collection_short_id: u32, index_id: u32) {
        self.by_index.remove(&(collection_short_id, index_id));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_cancelled_first_count_can_be_claimed_again() {
        let backlog = Backlog::default();
        let FirstCountClaim::Claimed(first) = backlog.first_count() else {
            panic!("the first count is free");
        };
        assert!(matches!(
            backlog.first_count(),
            FirstCountClaim::Initializing
        ));
        drop(first);

        let FirstCountClaim::Claimed(first) = backlog.first_count() else {
            panic!("the cancelled claim is free again");
        };
        first.complete();
        assert!(matches!(backlog.first_count(), FirstCountClaim::Ready));
    }

    #[test]
    fn reservations_bound_admission_and_return_on_commit_or_abort() {
        let backlog = Backlog::default();
        backlog.observe_stored(3);
        backlog.observe_stored(3);
        assert_eq!(backlog.pending(), 3);

        assert!(backlog.try_reserve(4));
        assert!(!backlog.try_reserve(4));
        assert_eq!(backlog.pending(), 4);

        backlog.commit_reserved(1);
        assert_eq!(backlog.pending(), 4);
        backlog.sub(1);
        assert_eq!(backlog.pending(), 3);

        assert!(backlog.try_reserve(4));
        backlog.abort_reserved(1);
        assert_eq!(backlog.pending(), 3);
        backlog.sub(2);
        assert_eq!(backlog.pending(), 1);
    }
}
