//! A transaction's own view of the collections: the ones it loaded or
//! changed, the ones it created, and the branchable-collection ACP
//! registrations its creates owe before the commit.
//!
//! Every handle a transaction is lent to (a request's fetcher, mutator and
//! collection provider) reads and adds to it through `&self`, with no lock:
//! the collections are one immutable snapshot swapped whole, which readers
//! never wait on, and the owed registrations a queue. Only the transaction's
//! owner writes, one request at a time, so a swap never races another. A
//! statement savepoint is a snapshot of both, taken and put back while the
//! transaction is held alone.
//!
//! The collection cache and the created set sit behind `Arc`s, so a clone of
//! the snapshot (a read, a savepoint, the start of a swap) is a few
//! references. A load copies only the cache's short recent layer, never the
//! collections already loaded ([`CollectionCache`]), and the created set is
//! built by the first create. A replaced snapshot waits for kovan's deferred
//! reclamation, so what it holds alone is what a load leaves behind.

use std::sync::Arc;

use rapidhash::RapidHashSet;
use regolith::sync::{Atom, SegQueue};
use schema::CollectionVersion;

use super::OwedAcpRegistration;
use crate::collection::cache::CollectionCache;
use crate::collection::Collection;

#[derive(Clone, Default)]
struct Collections {
    cache: CollectionCache,
    created: Option<Arc<RapidHashSet<String>>>,
    /// The created collections that are downsamples, by collection id. It is
    /// absent until the transaction creates one, which is what lets a write
    /// skip the search for them.
    created_downsamples: Option<Arc<RapidHashSet<String>>>,
}

pub(super) struct Catalog {
    collections: Atom<Collections>,
    owed: SegQueue<OwedAcpRegistration>,
    /// The collection version the running request works through, if it
    /// names one: it answers lookups of its own name ahead of the cache,
    /// which it never changes, so clearing it puts every lookup back
    /// (`proofs/lean/CatalogPin.lean`, `proofs/tla/VersionPin.tla`).
    pinned: Atom<Option<Collection>>,
}

/// What a statement savepoint puts back.
pub(super) struct Snapshot {
    collections: Collections,
    owed: Vec<OwedAcpRegistration>,
}

impl Catalog {
    pub(super) fn new() -> Self {
        Self {
            collections: Atom::new(Collections::default()),
            owed: SegQueue::new(),
            pinned: Atom::new(None),
        }
    }

    /// Pins `collection` for the running request: lookups of its name answer
    /// it until [`unpin`](Self::unpin).
    pub(super) fn pin(&self, collection: Collection) {
        self.pinned.store(Some(collection));
    }

    /// Clears the pin, so lookups answer the cache again.
    pub(super) fn unpin(&self) {
        self.pinned.store(None);
    }

    /// The pinned collection, when it carries the name `name`.
    pub(super) fn pinned(&self, name: &str) -> Option<Collection> {
        self.pinned.peek(|pinned| {
            pinned
                .as_ref()
                .filter(|collection| collection.name() == name)
                .cloned()
        })
    }

    /// Whether the pinned collection is version `version_id`.
    pub(super) fn pins(&self, version_id: &str) -> bool {
        self.pinned.peek(|pinned| {
            pinned
                .as_ref()
                .is_some_and(|collection| collection.version_id() == version_id)
        })
    }

    fn update(&self, mut change: impl FnMut(&mut Collections)) {
        self.collections.rcu(|current| {
            let mut next = current.clone();
            change(&mut next);
            next
        });
    }

    /// The collection named `name`: the pinned version when it carries that
    /// name, otherwise what the cache holds.
    pub(super) fn get(&self, name: &str) -> Option<Collection> {
        self.pinned(name).or_else(|| {
            self.collections
                .peek(|collections| collections.cache.get(name).cloned())
        })
    }

    pub(super) fn add(&self, collection: Collection) {
        self.update(|collections| collections.cache.add(collection.clone()));
    }

    pub(super) fn remove(&self, name: &str) {
        self.update(|collections| {
            collections.cache.remove(name);
        });
    }

    /// Replaces every cached collection with `all`, the full set.
    pub(super) fn populate(&self, all: Vec<Collection>) {
        self.update(|collections| collections.cache.populate(all.iter().cloned()));
    }

    pub(super) fn is_fully_populated(&self) -> bool {
        self.collections
            .peek(|collections| collections.cache.is_fully_populated())
    }

    pub(super) fn names(&self) -> Vec<String> {
        self.collections
            .peek(|collections| collections.cache.names())
    }

    pub(super) fn mark_created(&self, collection: &CollectionVersion) {
        let collection_id = &collection.collection_id;
        let is_downsample = collection.downsample_interval.is_some();
        self.update(|collections| {
            Arc::make_mut(collections.created.get_or_insert_default())
                .insert(collection_id.clone());
            if is_downsample {
                Arc::make_mut(collections.created_downsamples.get_or_insert_default())
                    .insert(collection_id.clone());
            }
        });
    }

    pub(super) fn was_created(&self, collection_id: &str) -> bool {
        self.collections.peek(|collections| {
            collections
                .created
                .as_ref()
                .is_some_and(|created| created.contains(collection_id))
        })
    }

    /// The downsample collections this transaction created. A transaction
    /// that created none, whatever else it created, answers without reading
    /// the cache.
    pub(super) fn created_downsamples(&self) -> Vec<Collection> {
        self.collections.peek(|collections| {
            let Some(created) = &collections.created_downsamples else {
                return Vec::new();
            };
            collections
                .cache
                .names()
                .iter()
                .filter_map(|name| collections.cache.get(name))
                .filter(|collection| created.contains(collection.collection_id()))
                .cloned()
                .collect()
        })
    }

    pub(super) fn owe(&self, registration: OwedAcpRegistration) {
        self.owed.push(registration);
    }

    pub(super) fn owes(&self) -> bool {
        !self.owed.is_empty()
    }

    /// Takes every owed registration, in the order they were staged.
    pub(super) fn take_owed(&self) -> Vec<OwedAcpRegistration> {
        std::iter::from_fn(|| self.owed.pop()).collect()
    }

    /// What a savepoint set now puts back. Called with the transaction held
    /// alone.
    pub(super) fn snapshot(&self) -> Snapshot {
        let owed = self.take_owed();
        owed.iter()
            .cloned()
            .for_each(|registration| self.owed.push(registration));
        Snapshot {
            collections: self.collections.load_clone(),
            owed,
        }
    }

    /// Puts `snapshot` back. Called with the transaction held alone.
    pub(super) fn restore(&self, snapshot: Snapshot) {
        self.collections.store(snapshot.collections);
        while self.owed.pop().is_some() {}
        snapshot
            .owed
            .into_iter()
            .for_each(|registration| self.owed.push(registration));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn version(name: &str) -> CollectionVersion {
        CollectionVersion::new(name, name, name, vec![])
    }

    fn downsample(name: &str) -> CollectionVersion {
        CollectionVersion {
            downsample_interval: Some("1s".into()),
            ..version(name)
        }
    }

    fn collection(name: &str) -> Collection {
        Collection::new(version(name), crdt::Crdts::default())
    }

    #[test]
    fn handles_sharing_the_catalog_see_each_others_changes() {
        let catalog = Catalog::new();
        let (first, second) = (&catalog, &catalog);
        first.add(collection("users"));
        assert_eq!(
            second.get("users").map(|c| c.name().to_owned()),
            Some("users".into())
        );
        second.mark_created(&version("users"));
        assert!(first.was_created("users"));
        first.remove("users");
        assert!(second.get("users").is_none());
        assert!(
            second.was_created("users"),
            "creation outlives the cache entry"
        );
    }

    #[test]
    fn a_full_load_replaces_the_cache_and_a_removal_ends_its_completeness() {
        let catalog = Catalog::new();
        catalog.add(collection("stale"));
        catalog.populate(vec![collection("a"), collection("b")]);
        assert!(catalog.is_fully_populated());
        let mut names = catalog.names();
        names.sort();
        assert_eq!(names, ["a", "b"]);
        catalog.remove("a");
        assert!(!catalog.is_fully_populated());
    }

    #[test]
    fn a_savepoint_puts_back_the_collections_and_the_owed_registrations() {
        let catalog = Catalog::new();
        catalog.add(collection("kept"));
        let snapshot = catalog.snapshot();
        catalog.add(collection("undone"));
        catalog.mark_created(&version("undone"));
        catalog.remove("kept");
        catalog.restore(snapshot);
        assert!(catalog.get("kept").is_some());
        assert!(catalog.get("undone").is_none());
        assert!(!catalog.was_created("undone"));
        assert!(!catalog.owes());
    }

    #[test]
    fn only_a_created_downsample_is_tracked_as_one() {
        let catalog = Catalog::new();
        catalog.add(collection("plain"));
        catalog.mark_created(&version("plain"));
        catalog.add(Collection::new(
            downsample("loaded"),
            crdt::Crdts::default(),
        ));
        assert!(catalog.created_downsamples().is_empty());
        assert!(
            catalog
                .collections
                .peek(|collections| collections.created_downsamples.is_none()),
            "a transaction that created no downsample keeps no list to search"
        );

        let snapshot = catalog.snapshot();
        catalog.add(Collection::new(
            downsample("rollup"),
            crdt::Crdts::default(),
        ));
        catalog.mark_created(&downsample("rollup"));
        let names: Vec<_> = catalog
            .created_downsamples()
            .iter()
            .map(|collection| collection.name().to_owned())
            .collect();
        assert_eq!(names, ["rollup"]);

        catalog.restore(snapshot);
        assert!(catalog.created_downsamples().is_empty());
    }
}
