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

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;

use rapidhash::{RapidHashMap, RapidHashSet};
use regolith::sync::{Atom, SegQueue};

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
    created_downsamples: Option<Arc<RapidHashMap<String, Collection>>>,
    /// The names the transaction deleted and has not given to a collection
    /// since, which the committed definitions must not answer for.
    deleted: Option<Arc<RapidHashSet<String>>>,
}

pub(super) struct Catalog {
    collections: Atom<Collections>,
    owed: SegQueue<OwedAcpRegistration>,
    /// The collection version the running request works through, if it
    /// names one: it answers lookups of its own name ahead of the cache,
    /// which it never changes, so clearing it puts every lookup back
    /// (`proofs/lean/CatalogPin.lean`, `proofs/tla/VersionPin.tla`).
    pinned: Atom<Option<Collection>>,
    /// Which catalog this is, unique in the process: no two transactions'
    /// views share it.
    serial: u64,
    /// How many changes this catalog has taken, the pin and every savepoint
    /// restore included, each counted once it is in place.
    generation: AtomicU64,
}

/// The serial the next catalog takes.
static NEXT_SERIAL: AtomicU64 = AtomicU64::new(0);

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
            serial: NEXT_SERIAL.fetch_add(1, Ordering::Relaxed),
            generation: AtomicU64::new(0),
        }
    }

    /// This catalog's serial and how many changes it has taken: equal pairs
    /// read at two moments mean no change landed between them.
    pub(super) fn stamp(&self) -> (u64, u64) {
        (self.serial, self.generation.load(Ordering::Acquire))
    }

    fn changed(&self) {
        self.generation.fetch_add(1, Ordering::AcqRel);
    }

    /// Pins `collection` for the running request: lookups of its name answer
    /// it until [`unpin`](Self::unpin).
    pub(super) fn pin(&self, collection: Collection) {
        self.pinned.store(Some(collection));
        self.changed();
    }

    /// Clears the pin, so lookups answer the cache again.
    pub(super) fn unpin(&self) {
        self.pinned.store(None);
        self.changed();
    }

    /// The version id of the pinned collection, if one is pinned.
    pub(super) fn pinned_version(&self) -> Option<String> {
        self.pinned.peek(|pinned| {
            pinned
                .as_ref()
                .map(|collection| collection.version_id().to_owned())
        })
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

    fn update(&self, mut change: impl UpdateCallback) {
        self.collections.rcu(|current| {
            let mut next = current.clone();
            change(&mut next);
            next
        });
        self.changed();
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
        self.update(|collections| {
            collections.undelete(collection.name());
            collections.follow_created_definition(&collection);
            collections.cache.add(collection.clone());
        });
    }

    pub(super) fn add_named(&self, name: &str, collection: Collection) {
        self.update(|collections| {
            collections.undelete(name);
            collections.follow_created_definition(&collection);
            collections.cache.add_named(name, collection.clone());
        });
    }

    /// Drops the cached definition of `name` so the next read reloads it. A
    /// staged created downsample stays tracked: the collection still exists.
    pub(super) fn uncache(&self, name: &str) {
        self.update(|collections| {
            collections.cache.remove(name);
        });
    }

    /// Forgets a collection the transaction deleted, including its staged
    /// created downsample. The cached entry is keyed by the registered `name`,
    /// while the staged downsample is keyed by the collection identity, since
    /// a rename changes the definition's name.
    pub(super) fn remove(&self, name: &str, collection_id: &str) {
        self.update(|collections| {
            collections.cache.remove(name);
            Arc::make_mut(collections.deleted.get_or_insert_default()).insert(name.to_owned());
            if let Some(downsamples) = collections.created_downsamples.as_mut() {
                Arc::make_mut(downsamples).remove(collection_id);
                if downsamples.is_empty() {
                    collections.created_downsamples = None;
                }
            }
        });
    }

    /// Drops every cached collection while keeping the staged created
    /// downsample definitions, so their latest patched versions remain visible
    /// to later validation in the transaction.
    pub(super) fn invalidate(&self) {
        self.update(|collections| collections.cache = CollectionCache::default());
    }

    /// Replaces every cached collection with `all`, the full set.
    pub(super) fn populate(&self, all: Vec<(String, Collection)>) {
        self.update(|collections| {
            collections.cache.populate_named(
                all.iter()
                    .map(|(name, collection)| (name.as_str(), collection.clone())),
            );
        });
    }

    pub(super) fn is_fully_populated(&self) -> bool {
        self.collections
            .peek(|collections| collections.cache.is_fully_populated())
    }

    pub(super) fn names(&self) -> Vec<String> {
        self.collections
            .peek(|collections| collections.cache.names())
    }

    pub(super) fn mark_created(&self, collection: &Collection) {
        let collection_id = collection.collection_id();
        self.update(|collections| {
            collections.undelete(collection.name());
            Arc::make_mut(collections.created.get_or_insert_default())
                .insert(collection_id.to_owned());
            collections.follow_created_definition(collection);
        });
    }

    /// Whether the transaction deleted the collection named `name` and has
    /// not made one of that name since.
    pub(super) fn was_deleted(&self, name: &str) -> bool {
        self.collections.peek(|collections| {
            collections
                .deleted
                .as_ref()
                .is_some_and(|deleted| deleted.contains(name))
        })
    }

    pub(super) fn deleted_names(&self) -> Vec<String> {
        self.collections.peek(|collections| {
            collections
                .deleted
                .as_ref()
                .map(|deleted| deleted.iter().cloned().collect())
                .unwrap_or_default()
        })
    }

    pub(super) fn was_created(&self, collection_id: &str) -> bool {
        self.collections.peek(|collections| {
            collections
                .created
                .as_ref()
                .is_some_and(|created| created.contains(collection_id))
        })
    }

    /// The latest definitions of the downsample collections this transaction
    /// created. A transaction that created none, whatever else it created,
    /// answers without reading the cache.
    pub(super) fn created_downsamples(&self) -> Vec<Collection> {
        self.collections.peek(|collections| {
            let Some(downsamples) = &collections.created_downsamples else {
                return Vec::new();
            };
            let mut downsamples: Vec<_> = downsamples.values().cloned().collect();
            downsamples.sort_by(|left, right| left.name().cmp(right.name()));
            downsamples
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
        self.changed();
        while self.owed.pop().is_some() {}
        snapshot
            .owed
            .into_iter()
            .for_each(|registration| self.owed.push(registration));
    }
}

trait UpdateCallback: FnMut(&mut Collections) {}

impl<CallbackImplementation> UpdateCallback for CallbackImplementation where
    CallbackImplementation: FnMut(&mut Collections) + ?Sized
{
}

impl Collections {
    fn undelete(&mut self, name: &str) {
        let Some(deleted) = self.deleted.as_mut() else {
            return;
        };
        if !deleted.contains(name) {
            return;
        }
        Arc::make_mut(deleted).remove(name);
        if deleted.is_empty() {
            self.deleted = None;
        }
    }

    fn follow_created_definition(&mut self, collection: &Collection) {
        let Some(created) = &self.created else {
            return;
        };
        let collection_id = collection.collection_id();
        if !created.contains(collection_id) {
            return;
        }
        if collection.schema().downsample_interval.is_some() {
            Arc::make_mut(self.created_downsamples.get_or_insert_default())
                .insert(collection_id.to_owned(), collection.clone());
        } else if let Some(downsamples) = self.created_downsamples.as_mut() {
            Arc::make_mut(downsamples).remove(collection_id);
            if downsamples.is_empty() {
                self.created_downsamples = None;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use schema::CollectionVersion;

    fn version(name: &str) -> CollectionVersion {
        CollectionVersion::new(name, name, name, vec![])
    }

    fn downsample(name: &str) -> CollectionVersion {
        CollectionVersion {
            downsample_interval: Some("1s".into()),
            ..version(name)
        }
    }

    type CatalogChange = fn(&Catalog);

    fn collection(name: &str) -> Collection {
        Collection::new(version(name), crdt::Crdts::default())
    }

    #[test]
    #[mantra_macros::req_test("go.collection.delete.with_documents")]
    fn an_inactive_write_attempt_conflicts_with_deletion_of_its_definition() {
        workers::block_on(async {
            use storage::corekv::Key;
            use storage::keys::systemstore::{CollectionKey, CollectionNameKey};

            let db =
                Arc::new(crate::DB::new(storage::RegolithStore::in_memory().unwrap()).unwrap());
            db.add_collection(
                &defra_core::RequestContext::ambient(),
                "type Users { name: String }",
            )
            .await
            .unwrap();
            let mut schema = db.require_collection("Users").unwrap().schema().clone();
            schema.is_active = false;
            let setup = db.new_txn(false).await.unwrap();
            setup
                .systemstore()
                .unwrap()
                .set(
                    &CollectionKey::new(&schema.version_id).bytes(),
                    &serde_json::to_vec(&schema).unwrap(),
                )
                .await
                .unwrap();
            setup
                .systemstore()
                .unwrap()
                .delete(&CollectionNameKey::new("Users").bytes())
                .await
                .unwrap();
            setup.commit().await.unwrap();
            let pinned = db.collection_with_index_actions(schema).await.unwrap();
            let writer = db.new_txn(false).await.unwrap();
            let loaded = writer
                .load_collection_for_write_attempt("Users", &pinned)
                .await
                .unwrap();
            writer
                .datastore()
                .unwrap()
                .set(&loaded.doc_key(1), b"row")
                .await
                .unwrap();
            db.delete_collection_version(pinned.version_id(), &[])
                .await
                .unwrap();
            assert!(writer.commit().await.unwrap_err().is_txn_conflict());
            let retry = db.new_txn(false).await.unwrap();
            assert!(matches!(
                retry
                    .load_collection_for_write_attempt("Users", &pinned)
                    .await,
                Err(crate::Error::CollectionNotFound(_))
            ));
            assert!(!retry
                .datastore()
                .unwrap()
                .has(&loaded.doc_key(1))
                .await
                .unwrap());
        })
        .unwrap()
    }

    /// Every change moves the stamp, a restore to an earlier snapshot too,
    /// and no two catalogs share a serial.
    #[test]
    fn every_change_moves_the_stamp() {
        let catalog = Catalog::new();
        assert_ne!(catalog.stamp().0, Catalog::new().stamp().0);
        let snapshot = catalog.snapshot();
        let changes: [CatalogChange; 7] = [
            |catalog| catalog.add(collection("users")),
            |catalog| catalog.remove("users", "users"),
            |catalog| catalog.populate(vec![("books".into(), collection("books"))]),
            |catalog| catalog.mark_created(&collection("books")),
            |catalog| catalog.pin(collection("books")),
            |catalog| catalog.unpin(),
            |catalog| catalog.restore(catalog.snapshot()),
        ];
        for change in changes {
            let before = catalog.stamp();
            change(&catalog);
            assert_eq!(catalog.stamp().0, before.0);
            assert!(catalog.stamp().1 > before.1);
        }
        let before = catalog.stamp();
        catalog.restore(snapshot);
        assert!(catalog.stamp().1 > before.1);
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
        second.mark_created(&collection("users"));
        assert!(first.was_created("users"));
        first.remove("users", "users");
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
        catalog.populate(vec![
            ("a".into(), collection("a")),
            ("b".into(), collection("b")),
        ]);
        assert!(catalog.is_fully_populated());
        let mut names = catalog.names();
        names.sort();
        assert_eq!(names, ["a", "b"]);
        catalog.remove("a", "a");
        assert!(!catalog.is_fully_populated());
    }

    #[test]
    fn a_savepoint_puts_back_the_collections_and_the_owed_registrations() {
        let catalog = Catalog::new();
        catalog.add(collection("kept"));
        let snapshot = catalog.snapshot();
        catalog.add(collection("undone"));
        catalog.mark_created(&collection("undone"));
        catalog.remove("kept", "kept");
        catalog.restore(snapshot);
        assert!(catalog.get("kept").is_some());
        assert!(catalog.get("undone").is_none());
        assert!(!catalog.was_created("undone"));
        assert!(!catalog.owes());
    }

    #[test]
    fn only_a_created_downsample_is_tracked_as_one() {
        let catalog = Catalog::new();
        let plain = collection("plain");
        catalog.add(plain.clone());
        catalog.mark_created(&plain);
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
        let rollup = Collection::new(downsample("rollup"), crdt::Crdts::default());
        catalog.add(rollup.clone());
        catalog.mark_created(&rollup);
        let names: Vec<_> = catalog
            .created_downsamples()
            .iter()
            .map(|collection| collection.name().to_owned())
            .collect();
        assert_eq!(names, ["rollup"]);

        catalog.restore(snapshot);
        assert!(catalog.created_downsamples().is_empty());
    }

    #[test]
    fn a_created_downsample_follows_its_cached_definition() {
        let catalog = Catalog::new();
        let plain = collection("rollup");
        catalog.add(plain.clone());
        catalog.mark_created(&plain);

        let rollup = Collection::new(downsample("rollup"), crdt::Crdts::default());
        catalog.add(rollup.clone());
        assert_eq!(
            catalog
                .created_downsamples()
                .iter()
                .map(|collection| collection.schema())
                .collect::<Vec<_>>(),
            vec![rollup.schema()]
        );

        catalog.invalidate();
        assert_eq!(
            catalog
                .created_downsamples()
                .iter()
                .map(|collection| collection.schema())
                .collect::<Vec<_>>(),
            vec![rollup.schema()],
            "cache invalidation must keep the latest staged definition"
        );

        catalog.add(plain.clone());
        assert!(
            catalog.created_downsamples().is_empty(),
            "a patch that removes the downsample directives removes it from the staged set"
        );

        catalog.invalidate();
        assert!(catalog.created_downsamples().is_empty());
        catalog.add(rollup.clone());
        catalog.add_named("rollup", plain.clone());
        assert!(
            catalog.created_downsamples().is_empty(),
            "a new cache generation that removes the downsample directives updates the staged set"
        );
        catalog.add_named("rollup", rollup.clone());
        assert_eq!(
            catalog
                .created_downsamples()
                .iter()
                .map(|collection| collection.schema())
                .collect::<Vec<_>>(),
            vec![rollup.schema()],
            "a later cache generation that restores the downsample directives is tracked"
        );

        catalog.uncache("rollup");
        assert_eq!(
            catalog.created_downsamples().len(),
            1,
            "uncaching a collection keeps its staged downsample"
        );

        catalog.remove("rollup", "rollup");
        assert!(
            catalog.created_downsamples().is_empty(),
            "a deleted collection is no longer a staged downsample"
        );
    }

    #[test]
    fn removing_a_renamed_created_downsample_forgets_it() {
        let catalog = Catalog::new();
        let rollup_schema = CollectionVersion {
            collection_id: "col-rollup".into(),
            ..downsample("rollup")
        };
        let rollup = Collection::new(rollup_schema.clone(), crdt::Crdts::default());
        catalog.add(rollup.clone());
        catalog.mark_created(&rollup);

        let renamed = Collection::new(
            CollectionVersion {
                name: "shifted".into(),
                ..rollup_schema
            },
            crdt::Crdts::default(),
        );
        catalog.add_named("rollup", renamed);
        assert_eq!(
            catalog
                .created_downsamples()
                .iter()
                .map(|collection| collection.name())
                .collect::<Vec<_>>(),
            ["shifted"],
            "the staged downsample follows the renamed definition"
        );

        catalog.remove("rollup", "col-rollup");
        assert!(
            catalog.get("rollup").is_none(),
            "deleting by registered name removes the cached collection"
        );
        assert!(
            catalog.created_downsamples().is_empty(),
            "deleting by registered name forgets the renamed staged downsample"
        );
    }
}
