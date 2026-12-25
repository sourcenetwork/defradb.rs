//! The process-wide collection cache behind a schema epoch.
//!
//! Wraps the RCU'd [`CollectionMap`] so every successful swap bumps a
//! monotonic epoch. An unchanged epoch proves the committed collection set is
//! unchanged, which is what the introspection schema cache keys on. The
//! wrapper owns the bump rather than each of the many swap sites, so a swap
//! that skips it cannot be written.

use crate::collection::Collection;
use crate::collection::CollectionMap;
use crate::read::lensed::generation_cache::GenerationCache;
use kovan::Atom;
use regolith::sync::Notify;
use std::sync::Arc;

/// Called with the map each time a swap lands.
pub(crate) type ChangeHook = Arc<dyn Fn(&CollectionMap) + Send + Sync>;

#[derive(Clone)]
struct VersionedMap {
    map: CollectionMap,
    epoch: u64,
}

/// The process-wide [`CollectionMap`] with an epoch that advances on every swap.
pub(crate) struct EpochedCollections {
    map: Atom<VersionedMap>,
    changed: Notify,
    on_change: Atom<Option<ChangeHook>>,
    /// The collections read-only transactions loaded, by registered name, for
    /// one committed schema version. That version names every definition,
    /// index status and lens a load reads, so a snapshot that sees the same
    /// version would load the same collection. The map above follows the
    /// commits of this process instead, and may be ahead of a snapshot
    /// (`proofs/tla/CommittedHandles.tla`).
    pub(crate) committed: GenerationCache<Collection>,
}

impl EpochedCollections {
    pub(crate) fn new(map: CollectionMap) -> Self {
        Self {
            map: Atom::new(VersionedMap { map, epoch: 0 }),
            changed: Notify::new(),
            on_change: Atom::new(None),
            committed: GenerationCache::default(),
        }
    }

    /// Calls `hook` with the map after every later swap, in place of an earlier hook.
    pub(crate) fn set_on_change(&self, hook: ChangeHook) {
        self.on_change.store(Some(hook));
    }

    fn published(&self) {
        self.changed.notify_waiters();
        if let Some(hook) = self.on_change.load_clone() {
            hook(&self.load_clone());
        }
    }

    /// Read the map without cloning it.
    pub(crate) fn peek<R>(&self, f: impl PeekCallback<R>) -> R {
        self.map.peek(|versioned| f(&versioned.map))
    }

    /// Clone the current map out.
    pub(crate) fn load_clone(&self) -> CollectionMap {
        self.map.load_clone().map
    }

    /// Swap the map and its epoch in one RCU publication.
    pub(crate) fn rcu<F>(&self, mut f: F)
    where
        F: RcuCallback,
    {
        self.map.rcu(|old| VersionedMap {
            map: f(&old.map),
            epoch: old.epoch.wrapping_add(1),
        });
        self.published();
    }

    /// Publish `collection`, carrying every unchanged index status from the
    /// cache entry visible in commit order. `changes` names only the statuses
    /// the publishing transaction changed; `None` means built.
    pub(crate) fn publish(
        &self,
        collection: Collection,
        changes: &[(u32, Option<defra_core::ActionStatus>)],
    ) {
        let name = collection.name().to_string();
        self.publish_named(&name, collection, changes);
    }

    /// [`Self::publish`] for a collection whose registered lookup name is not
    /// the name in its definition.
    pub(crate) fn publish_named(
        &self,
        name: &str,
        collection: Collection,
        changes: &[(u32, Option<defra_core::ActionStatus>)],
    ) {
        self.rcu(|old| {
            let mut cache = old.clone();
            let current = old.by_id(collection.collection_id());
            cache.put_named(
                name,
                collection.with_current_index_actions(current, changes),
            );
            cache
        });
    }

    /// Change index statuses on the collection already in the cache, leaving
    /// its definition as later publications made it.
    pub(crate) fn publish_statuses(
        &self,
        collection_id: &str,
        changes: &[(u32, Option<defra_core::ActionStatus>)],
    ) {
        self.rcu(|old| {
            let mut cache = old.clone();
            if let Some(current) = old.by_id(collection_id) {
                cache.put(current.with_current_index_actions(Some(current), changes));
            }
            cache
        });
    }

    /// Publish several unchanged-status collections in one cache swap.
    pub(crate) fn publish_many(&self, collections: Vec<Collection>) {
        self.rcu(|old| {
            let mut cache = old.clone();
            for collection in &collections {
                let current = old.by_id(collection.collection_id());
                cache.put(collection.with_current_index_actions(current, &[]));
            }
            cache
        });
    }

    /// Publish a reload only if no cache update has landed since it began.
    pub(crate) fn rcu_if_epoch<F>(&self, expected: u64, mut f: F) -> bool
    where
        F: RcuCallback,
    {
        let mut applied = false;
        self.map.rcu(|old| {
            if old.epoch != expected {
                applied = false;
                old.clone()
            } else {
                applied = true;
                VersionedMap {
                    map: f(&old.map),
                    epoch: old.epoch.wrapping_add(1),
                }
            }
        });
        if applied {
            self.published();
        }
        applied
    }

    /// Completed by the next publication of the collection map: a reader
    /// that only cares whether the set of collections changed waits here
    /// instead of scanning it on a timer.
    // The downsample task, its only reader outside tests, is native only.
    #[cfg(any(test, not(target_arch = "wasm32")))]
    pub(crate) fn changed(&self) -> regolith::sync::Notified<'_> {
        self.changed.notified()
    }

    /// The current schema epoch.
    pub(crate) fn epoch(&self) -> u64 {
        self.map.peek(|versioned| versioned.epoch)
    }
}

pub(crate) trait PeekCallback<R>: FnOnce(&CollectionMap) -> R {}

impl<CallbackImplementation, R> PeekCallback<R> for CallbackImplementation where
    CallbackImplementation: FnOnce(&CollectionMap) -> R + ?Sized
{
}

pub(crate) trait RcuCallback: FnMut(&CollectionMap) -> CollectionMap {}

impl<CallbackImplementation> RcuCallback for CallbackImplementation where
    CallbackImplementation: FnMut(&CollectionMap) -> CollectionMap + ?Sized
{
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reload_cannot_overwrite_a_newer_publication() {
        let collections = EpochedCollections::new(CollectionMap::default());
        let snapshot_epoch = collections.epoch();

        collections.rcu(|map| map.clone());

        assert!(!collections.rcu_if_epoch(snapshot_epoch, |map| map.clone()));
        assert_eq!(collections.epoch(), snapshot_epoch + 1);
    }

    struct Count(std::sync::atomic::AtomicUsize);

    impl std::task::Wake for Count {
        fn wake(self: std::sync::Arc<Self>) {
            self.0.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        }
    }

    #[test]
    fn a_publication_wakes_a_reader_waiting_on_the_collection_set() {
        use std::future::Future;
        use std::task::{Context, Waker};

        let collections = EpochedCollections::new(CollectionMap::default());
        let count = std::sync::Arc::new(Count(std::sync::atomic::AtomicUsize::new(0)));
        let waker = Waker::from(count.clone());
        let mut cx = Context::from_waker(&waker);
        let mut waiting = std::pin::pin!(collections.changed());
        assert!(
            waiting.as_mut().poll(&mut cx).is_pending(),
            "nothing published yet"
        );

        collections.rcu(|map| map.clone());
        assert_eq!(
            count.0.load(std::sync::atomic::Ordering::SeqCst),
            1,
            "the publication woke the reader"
        );
        assert!(waiting.as_mut().poll(&mut cx).is_ready());
    }

    #[test]
    fn a_reload_refused_by_its_epoch_does_not_wake_readers() {
        use std::future::Future;
        use std::task::{Context, Waker};

        let collections = EpochedCollections::new(CollectionMap::default());
        collections.rcu(|map| map.clone());
        let stale = collections.epoch();
        collections.rcu(|map| map.clone());

        let mut waiting = std::pin::pin!(collections.changed());
        let count = std::sync::Arc::new(Count(std::sync::atomic::AtomicUsize::new(0)));
        let waker = Waker::from(count.clone());
        let mut cx = Context::from_waker(&waker);
        assert!(waiting.as_mut().poll(&mut cx).is_pending());
        assert!(!collections.rcu_if_epoch(stale, |map| map.clone()));
        assert_eq!(
            count.0.load(std::sync::atomic::Ordering::SeqCst),
            0,
            "an unchanged map is not a change"
        );
    }

    #[test]
    fn reload_publishes_when_no_publication_intervened() {
        let collections = EpochedCollections::new(CollectionMap::default());
        let snapshot_epoch = collections.epoch();

        assert!(collections.rcu_if_epoch(snapshot_epoch, |map| map.clone()));
        assert_eq!(collections.epoch(), snapshot_epoch + 1);
    }
}
