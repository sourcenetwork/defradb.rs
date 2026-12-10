//! Takes the resident codes of an idle index for an index whose searches
//! keep being refused room for the codes they read.
//!
//! Idle is measured against the index that needs the room, not against the
//! node: an index is idle to a requester once the requester has been
//! searched [`IDLE_SEARCHES`] times since the index's last search. So an
//! index searched as often as its neighbours is never idle to them, however
//! many indexes the node serves and however busy it is. Of the idle indexes
//! the least recently searched one goes first, and the requester never takes
//! its own codes.
//!
//! The taken codes keep their charge until the searches still reading them
//! let go; then their bytes are back in the budget, and the reclaimed index
//! takes room again like any other when it is searched or reloaded. Modeled
//! in `proofs/tla/VectorCacheReclamation.tla`; the accounting is proved in
//! `proofs/lean/VectorCacheReclamation.lean`.

use std::sync::atomic::{fence, AtomicU64, AtomicUsize, Ordering};
use std::sync::Arc;

use kovan_map::HopscotchMap;
use rapidhash::fast::RandomState;

use super::cache::CodeCache;
use crate::index::vector::budget::MemoryBudget;

/// Searches of the requester an index sits out before it is idle to it, and
/// how many of its own searches a requester lets pass between looks for a
/// victim.
pub(super) const IDLE_SEARCHES: usize = 8;
/// Codes refused room between two looks before the second one runs. A code
/// left out during a reload, or read at another generation, is not counted.
pub(super) const REFUSED_CODES: usize = 8;

/// When an index was searched, in ticks of the node's count of searches.
#[derive(Debug, Default)]
pub(super) struct Activity {
    /// The tick of the latest search; zero before the first.
    last_search: AtomicU64,
    /// The ticks of the last [`IDLE_SEARCHES`] searches, as a ring.
    recent: [AtomicU64; IDLE_SEARCHES],
    /// Searches begun; the next one's slot in the ring.
    searches: AtomicU64,
    /// Codes refused room since the last look for a victim.
    refused: AtomicUsize,
}

impl Activity {
    pub(super) fn last_search(&self) -> u64 {
        self.last_search.load(Ordering::SeqCst)
    }

    /// Writes a search's tick `now` into the ring and returns which search
    /// of this index it is, from one.
    fn enter(&self, now: u64) -> u64 {
        let ordinal = self.searches.fetch_add(1, Ordering::Relaxed);
        let slot = (ordinal % IDLE_SEARCHES as u64) as usize;
        // An older search may be descheduled before it writes its tick.
        self.recent[slot].fetch_max(now, Ordering::Relaxed);
        ordinal + 1
    }

    /// Publishes `now` as the latest search. Other searches of this index
    /// may have entered since: until they publish too, the ring is ahead of
    /// the latest tick, which is why a requester is left out of its own look.
    fn publish(&self, now: u64) {
        self.last_search.fetch_max(now, Ordering::SeqCst);
        // Paired with the fence in `CodeCache::take`: either that swap's
        // second check sees this search, or this search loads the swapped
        // table. Without both fences each side may read the other's old value.
        fence(Ordering::SeqCst);
    }

    /// The last tick before this index's latest [`IDLE_SEARCHES`] searches:
    /// an index last searched at or before it is idle to this one. `None`
    /// until this index has been searched that often.
    fn idle_through(&self) -> Option<u64> {
        let oldest = self
            .recent
            .iter()
            .map(|tick| tick.load(Ordering::Relaxed))
            .min()?;
        oldest.checked_sub(1)
    }
}

#[derive(Debug)]
pub(super) struct Registry {
    indexes: HopscotchMap<(u32, u32), Arc<CodeCache>, RandomState>,
    /// Searches begun on the node.
    clock: AtomicU64,
}

impl Default for Registry {
    fn default() -> Self {
        Self {
            indexes: HopscotchMap::with_hasher(RandomState::default()),
            clock: AtomicU64::new(0),
        }
    }
}

impl Registry {
    /// Takes the codes of the index idle to `requester` that was searched
    /// longest ago. One whose codes changed or that was searched meanwhile
    /// is passed over for the next.
    fn reclaim(&self, requester: &CodeCache) -> bool {
        if requester.detached() {
            return false;
        }
        let Some(idle_through) = requester.activity.idle_through() else {
            return false;
        };
        let mut idle: Vec<_> = self
            .indexes
            .values()
            .filter(|victim| !std::ptr::eq(requester, victim.as_ref()))
            .map(|victim| (victim.activity.last_search(), victim))
            .filter(|(last_search, _)| *last_search <= idle_through)
            .collect();
        idle.sort_unstable_by_key(|(last_search, _)| *last_search);
        let reclaimed = idle.iter().any(|(_, victim)| {
            victim
                .idle(idle_through)
                .is_some_and(|codes| victim.take(codes, idle_through))
        });
        if reclaimed {
            // The swap retired the table on this thread. Its charge follows
            // the allocation until readers (including other workers) drain.
            kovan::flush();
        }
        reclaimed
    }
}

/// One search of a resident-codes index, counted from its start.
pub(super) struct Search<'search> {
    cache: &'search CodeCache,
    registry: Arc<Registry>,
    /// Which search of its index this is, from one.
    ordinal: u64,
}

impl<'search> Search<'search> {
    pub(super) fn begin(cache: &'search CodeCache, registry: Arc<Registry>) -> Self {
        let now = registry.clock.fetch_add(1, Ordering::Relaxed) + 1;
        let ordinal = cache.activity.enter(now);
        cache.activity.publish(now);
        Self {
            cache,
            registry,
            ordinal,
        }
    }

    /// Counts the codes this search was refused room for. Every
    /// [`IDLE_SEARCHES`]th search of its index looks for a victim, if at
    /// least [`REFUSED_CODES`] codes were refused since the last look.
    pub(super) fn finish(self, refused: usize) {
        let activity = &self.cache.activity;
        if refused > 0 {
            activity.refused.fetch_add(refused, Ordering::Relaxed);
        }
        if !self.ordinal.is_multiple_of(IDLE_SEARCHES as u64) {
            return;
        }
        if activity.refused.swap(0, Ordering::Relaxed) >= REFUSED_CODES {
            self.registry.reclaim(self.cache);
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

    /// Drops the caches of an index that no longer exists, and leaves them
    /// out of reclamation. A search that began before the drop keeps its
    /// handle and can no longer load or keep anything through it. Nothing
    /// rebuilds the caches, since no search can name a dropped index; one
    /// that began before the drop and asks for them afterwards makes a new
    /// entry that nothing evicts again.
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
