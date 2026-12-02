use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Weak};

use rapidhash::fast::RandomState;
use regolith::sync::HopscotchMap;

use super::{CodeCache, Loaded};

// Count searches instead of time so the same rule works on every target.
const IDLE_SEARCHES: u64 = 8;

#[derive(Debug)]
pub(super) struct Registry {
    pub(super) by_index: HopscotchMap<(u32, u32), Arc<CodeCache>, RandomState>,
    searches: AtomicU64,
    last_sweep: AtomicU64,
}

impl Default for Registry {
    fn default() -> Self {
        Self {
            by_index: HopscotchMap::with_hasher(RandomState::default()),
            searches: AtomicU64::new(0),
            last_sweep: AtomicU64::new(0),
        }
    }
}

impl Registry {
    fn reclaim(&self, requester: &CodeCache, now: u64) {
        let last = self.last_sweep.load(Ordering::Relaxed);
        if now.saturating_sub(last) < IDLE_SEARCHES
            || self
                .last_sweep
                .compare_exchange(last, now, Ordering::Relaxed, Ordering::Relaxed)
                .is_err()
        {
            return;
        }

        let cutoff = now - IDLE_SEARCHES;
        let victim = self
            .by_index
            .values()
            .filter_map(|cache| {
                let last = cache.last_search.load(Ordering::Relaxed);
                (last <= cutoff
                    && !std::ptr::eq(requester, cache.as_ref())
                    && cache.resident_bytes() > 0)
                    .then_some((last, cache))
            })
            .min_by_key(|(last, _)| *last);
        if let Some((_, victim)) = victim {
            victim.reclaim_codes(cutoff);
        }
    }
}

impl CodeCache {
    pub(in crate::index::vector::engine::diskann) fn on_search(&self, generation: u64) {
        let Some(registry) = self.registry.as_ref().and_then(Weak::upgrade) else {
            return;
        };
        let now = registry.searches.fetch_add(1, Ordering::Relaxed) + 1;
        if self.last_search.fetch_max(now, Ordering::Relaxed) == u64::MAX {
            return;
        }
        let loaded = self.loaded.load();
        if loaded.generation != Some(generation)
            || loaded.loading.is_some()
            || loaded.refused_miss.load(Ordering::Relaxed) == 0
        {
            return;
        }
        let bytes = loaded.refused_miss.swap(0, Ordering::Relaxed);
        drop(loaded);
        if bytes > self.budget.limit().saturating_sub(self.budget.used()) {
            registry.reclaim(self, now);
        }
    }

    fn reclaim_codes(&self, cutoff: u64) {
        let current = self.loaded.load();
        if current.loading.is_some() || self.last_search.load(Ordering::Relaxed) > cutoff {
            return;
        }
        // Keep the graph generation so the next search can refill just its misses.
        let empty = Arc::new(Loaded::empty(&self.budget, current.generation, None));
        if self.loaded.compare_and_swap(&current, empty).is_ok() {
            current.release();
            drop(current);
            kovan::flush();
        }
    }
}
