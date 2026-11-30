//! Reclaim one idle index's resident codes when a search repeatedly misses
//! and the node cannot afford to keep what it reads.

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;

use rapidhash::fast::RandomState;
use regolith::sync::HopscotchMap;

use super::cache::CodeCache;
use crate::index::vector::budget::MemoryBudget;

/// Search starts anywhere on the node serve as the recency clock.
const IDLE_SEARCHES: u64 = 8;
/// Wait for several budget refusals across searches before looking for a
/// victim. Cold misses during a refresh do not count as budget pressure.
pub(super) const REFUSED_CODES: usize = 8;

#[derive(Debug)]
pub(super) struct Registry {
    indexes: HopscotchMap<(u32, u32), Arc<CodeCache>, RandomState>,
    clock: AtomicU64,
    last_scan: AtomicU64,
}

impl Default for Registry {
    fn default() -> Self {
        Self {
            indexes: HopscotchMap::with_hasher(RandomState::default()),
            clock: AtomicU64::new(0),
            last_scan: AtomicU64::new(0),
        }
    }
}

impl Registry {
    fn touch(&self, cache: &CodeCache) {
        let now = self.clock.fetch_add(1, Ordering::Relaxed) + 1;
        // An older search may be descheduled before it publishes its ticket.
        cache.last_search.fetch_max(now, Ordering::Relaxed);
    }

    fn reclaim(&self, requester: &CodeCache) -> bool {
        if requester.detached() || self.indexes.len() < 2 {
            return false;
        }
        let now = self.clock.load(Ordering::Relaxed);
        let previous = self.last_scan.load(Ordering::Relaxed);
        if now.saturating_sub(previous) < IDLE_SEARCHES
            || self
                .last_scan
                .compare_exchange(previous, now, Ordering::Relaxed, Ordering::Relaxed)
                .is_err()
        {
            return false;
        }

        let reclaimed = self.indexes.values().any(|victim| {
            !std::ptr::eq(requester, victim.as_ref()) && victim.reclaim(now - IDLE_SEARCHES)
        });
        if reclaimed {
            // The swap retired the table on this thread. Its charge follows
            // the allocation until readers (including other workers) drain.
            kovan::flush();
        }
        reclaimed
    }
}

pub(super) struct Search<'search> {
    cache: &'search CodeCache,
    registry: Arc<Registry>,
}

impl<'search> Search<'search> {
    pub(super) fn begin(cache: &'search CodeCache, registry: Arc<Registry>) -> Self {
        registry.touch(cache);
        Self { cache, registry }
    }

    pub(super) fn finish(self, refused: usize) {
        if refused == 0 {
            return;
        }
        let previous = self.cache.refused.fetch_add(refused, Ordering::Relaxed);
        if previous.saturating_add(refused) >= REFUSED_CODES && self.registry.reclaim(self.cache) {
            self.cache.refused.store(0, Ordering::Relaxed);
        }
    }
}

/// One [`CodeCache`] per DiskANN index, owned by the database, all charged
/// to one budget.
#[derive(Debug)]
pub struct CodeCaches {
    registry: Arc<Registry>,
    budget: Arc<MemoryBudget>,
}

/// Caches nothing is refused from, for indexes used outside a node.
impl Default for CodeCaches {
    fn default() -> Self {
        Self::new(MemoryBudget::unlimited())
    }
}

#[cfg(test)]
thread_local! {
    /// Test-only: the [`CodeCaches`] this thread built.
    pub(crate) static BUILT: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

impl CodeCaches {
    pub fn new(budget: Arc<MemoryBudget>) -> Self {
        #[cfg(test)]
        BUILT.with(|built| built.set(built.get() + 1));
        Self {
            registry: Arc::new(Registry::default()),
            budget,
        }
    }

    /// The budget every cache here is charged to.
    pub fn budget(&self) -> &Arc<MemoryBudget> {
        &self.budget
    }

    pub fn get(&self, collection_short_id: u32, index_id: u32) -> Arc<CodeCache> {
        let key = (collection_short_id, index_id);
        // Looked up first so a hit allocates no cache to throw away.
        self.registry.indexes.get(&key).unwrap_or_else(|| {
            let cache = CodeCache::with_registry(self.budget.clone(), &self.registry);
            self.registry.indexes.get_or_insert(key, Arc::new(cache))
        })
    }

    /// Retires the index cache and invalidates any reload using that handle.
    pub fn evict(&self, collection_short_id: u32, index_id: u32) {
        if let Some(cache) = self
            .registry
            .indexes
            .remove(&(collection_short_id, index_id))
        {
            cache.detach();
            kovan::flush();
        }
    }

    /// [`evict`](Self::evict) for every index of a dropped collection.
    pub fn evict_collection(&self, collection_short_id: u32) {
        let dropped: Vec<_> = self
            .registry
            .indexes
            .keys()
            .filter(|(collection, _)| *collection == collection_short_id)
            .collect();
        for (collection, index) in dropped {
            self.evict(collection, index);
        }
    }

    /// How many indexes have caches.
    pub fn len(&self) -> usize {
        self.registry.indexes.len()
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
}

#[cfg(test)]
#[path = "../../../../../tests/vector/reclamation_lifecycle.rs"]
mod tests;
