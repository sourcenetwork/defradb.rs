//! The committed collection definitions, keyed by the schema version they are
//! the view of.
//!
//! A read-only transaction, and a writable one that has changed no schema,
//! sees exactly the committed collection set of its snapshot. Every catalog
//! write advances the committed schema version in the transaction that made it
//! (`storage::keys::systemstore::SCHEMA_VERSION_KEY`), so one version value
//! names one immutable view: two snapshots that read the same version answer
//! the same definition for every collection name.
//!
//! A view answers the names the store registers its collections under, not the
//! names their definitions carry: a placeholder rename keeps the registered
//! name while changing the definition's, and a lookup or listing must follow
//! the registered one, as the per-collection path does.
//!
//! The value is therefore the key a process-wide cache of decoded query
//! schemas can use without reading a single definition key. A transaction that
//! has written a catalog key answers its own view and never reads here, so an
//! uncommitted definition never leaks into a cache a later transaction reads.
//!
//! The cache holds one view, not a map of them: a statement resolves its
//! collections from one snapshot, and the previous view is only reachable by a
//! transaction that opened before the change committed, which is at most the
//! few in flight. A version whose view is asked for while another is kept is
//! materialized again rather than evicting the newer one, so a slow statement
//! on an old snapshot can never make the next statement on the current
//! snapshot rebuild.

use std::sync::Arc;

use regolith::sync::Atom;
use schema::CollectionVersion;
use storage::corekv::IterOptions;

use crate::txn::LentTxn;

/// One view: the version it is of, and every collection that version holds.
pub(crate) struct SchemaView {
    version: u64,
    /// Every collection, in the order of the name it is registered under.
    collections: Vec<Entry>,
}

/// One collection of a view and the name it is looked up by.
struct Entry {
    /// The name the collection is registered under: the `/collection/name/`
    /// key it is reached by, which a placeholder rename keeps while the
    /// definition's own name changes. Lookups and listings answer this name,
    /// never the definition's.
    registered: String,
    /// The definition, under its own name.
    schema: Arc<CollectionVersion>,
}

/// The committed view, how often it had to be read again, and what became
/// of each build at the bound of one view.
pub(crate) struct SchemaViews {
    current: Atom<Option<Arc<SchemaView>>>,
    builds: std::sync::atomic::AtomicU64,
    /// Builds that evicted the view held for an older version.
    replacements: std::sync::atomic::AtomicU64,
    /// Builds for an older version than the one held, served once to the
    /// snapshot that asked and not kept.
    refusals: std::sync::atomic::AtomicU64,
}

impl SchemaViews {
    pub(crate) fn new() -> Self {
        Self {
            current: Atom::new(None),
            builds: std::sync::atomic::AtomicU64::new(0),
            replacements: std::sync::atomic::AtomicU64::new(0),
            refusals: std::sync::atomic::AtomicU64::new(0),
        }
    }

    /// The collections of the committed view `version`, from the cache when it
    /// holds that version and from the store otherwise.
    pub(crate) async fn collections(
        &self,
        txn: &LentTxn,
        version: u64,
    ) -> crate::Result<Arc<SchemaView>> {
        if let Some(view) = self.current.peek(|view| {
            view.as_ref()
                .filter(|view| view.version == version)
                .cloned()
        }) {
            return Ok(view);
        }
        let loaded = Arc::new(load_view(txn, version).await?);
        self.builds
            .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        self.publish(&loaded);
        Ok(loaded)
    }

    /// Keeps `loaded` as the one view, published whole, unless the view held
    /// is of a newer version. The cache's bound is one view: a build for a
    /// newer version evicts the held one, and a build for an older version is
    /// refused, because the older one is only ever served to a snapshot that
    /// opened before the newer version landed, and replacing would make the
    /// next current-version statement build again. Both are counted.
    fn publish(&self, loaded: &Arc<SchemaView>) {
        let mut outcome = Publish::Kept;
        self.current.rcu(|current| match current {
            Some(kept) if kept.version > loaded.version => {
                outcome = Publish::Refused(kept.version);
                current.clone()
            }
            Some(kept) if kept.version < loaded.version => {
                outcome = Publish::Replaced(kept.version);
                Some(Arc::clone(loaded))
            }
            _ => {
                outcome = Publish::Kept;
                Some(Arc::clone(loaded))
            }
        });
        match outcome {
            Publish::Kept => {}
            Publish::Replaced(evicted) => {
                let total = self
                    .replacements
                    .fetch_add(1, std::sync::atomic::Ordering::Relaxed)
                    + 1;
                tracing::debug!(
                    evicted,
                    version = loaded.version,
                    total,
                    "schema view replaced by a newer committed version"
                );
            }
            Publish::Refused(held) => {
                let total = self
                    .refusals
                    .fetch_add(1, std::sync::atomic::Ordering::Relaxed)
                    + 1;
                tracing::debug!(
                    held,
                    version = loaded.version,
                    total,
                    "schema view for an older committed version served uncached"
                );
            }
        }
    }

    /// How many builds evicted the view held for an older version.
    #[cfg(test)]
    pub(crate) fn replacement_count(&self) -> u64 {
        self.replacements.load(std::sync::atomic::Ordering::Relaxed)
    }

    /// How many builds were for an older version than the one held, and
    /// were not kept.
    #[cfg(test)]
    pub(crate) fn refusal_count(&self) -> u64 {
        self.refusals.load(std::sync::atomic::Ordering::Relaxed)
    }

    /// How many times a view has been read from the store: the cache answered
    /// every other lookup. Read by the tests that assert a warm statement
    /// issues no definition read.
    #[cfg(test)]
    pub(crate) fn build_count(&self) -> u64 {
        self.builds.load(std::sync::atomic::Ordering::Relaxed)
    }
}

/// What publishing a build did to the one view the cache holds.
enum Publish {
    /// Kept: the cache was empty or held this version.
    Kept,
    /// Kept, evicting the view of this older version.
    Replaced(u64),
    /// Not kept: the cache holds this newer version.
    Refused(u64),
}

impl SchemaView {
    /// A view of `version` holding `collections`, each with the name it is
    /// registered under, in the name order `get` searches. Sorting here is
    /// what makes `get` a binary search and what makes `names` answer in the
    /// order the runner lists collections in.
    fn new(version: u64, mut collections: Vec<Entry>) -> Self {
        collections.sort_unstable_by(|left, right| {
            left.registered.as_str().cmp(right.registered.as_str())
        });
        Self {
            version,
            collections,
        }
    }

    /// The version this view is of.
    pub(crate) fn version(&self) -> u64 {
        self.version
    }

    /// The collection `name` is registered under, if this view holds one.
    pub(crate) fn get(&self, name: &str) -> Option<Arc<CollectionVersion>> {
        self.collections
            .binary_search_by(|entry| entry.registered.as_str().cmp(name))
            .ok()
            .map(|at| Arc::clone(&self.collections[at].schema))
    }

    /// Every name this view holds a collection under, ascending.
    pub(crate) fn names(&self) -> Vec<String> {
        self.collections
            .iter()
            .map(|entry| entry.registered.clone())
            .collect()
    }
}

/// Read `version`'s collections from the transaction's snapshot.
///
/// Every read goes through the transaction, so the store reads a view needs
/// are reads the transaction made and nothing here changes the store.
async fn load_view(txn: &LentTxn, version: u64) -> crate::Result<SchemaView> {
    let systemstore = txn.systemstore()?;
    let prefix = storage::keys::systemstore::CollectionNameKey::name_prefix();
    let prefix_str = String::from_utf8(prefix.clone())
        .map_err(|error| crate::error::Error::Other(error.to_string()))?;
    let mut names = Vec::new();
    let mut iter = systemstore
        .iterator(IterOptions::new().with_prefix(prefix.clone()))
        .await
        .map_err(crate::error::Error::from)?;
    while let Some(pair) = iter.next().await.map_err(crate::error::Error::from)? {
        if let Ok(key) = String::from_utf8(pair.key.to_vec()) {
            if let Some(name) = key.strip_prefix(&prefix_str) {
                names.push(name.to_string());
            }
        }
    }
    iter.close().await.map_err(crate::error::Error::from)?;
    names.sort_unstable();

    let mut collections = Vec::with_capacity(names.len());
    let mut loaded = crate::collection::loader::LoadedCollections::default();
    for name in names {
        // A name whose definition is gone is an inconsistent store, which the
        // per-collection path also reads as absent: the view simply does not
        // hold it, rather than failing every statement on the node.
        if let Some(collection) = crate::collection::loader::query_collection_unpublished(
            txn,
            &systemstore,
            &name,
            &mut loaded,
        )
        .await
        .map_err(crate::error::Error::QueryBoundary)?
        {
            // The definition keeps its own name; the view answers the name the
            // store registers it under, which a placeholder rename may have
            // left different from it.
            collections.push(Entry {
                registered: name,
                schema: collection.schema_for_queries(),
            });
        } else {
            tracing::warn!(
                collection_name = %name,
                "collection name maps to no definition; leaving it out of the schema view"
            );
        }
    }
    loaded
        .publish(txn)
        .await
        .map_err(crate::error::Error::QueryBoundary)?;
    Ok(SchemaView::new(version, collections))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn collection(name: &str, version: &str) -> Arc<CollectionVersion> {
        Arc::new(
            serde_json::from_value(serde_json::json!({
                "Name": name,
                "VersionID": version,
            }))
            .expect("a minimal collection version"),
        )
    }

    /// An entry whose definition is under `name`, registered under
    /// `registered`.
    fn entry(registered: &str, name: &str, version: &str) -> Entry {
        Entry {
            registered: registered.to_owned(),
            schema: collection(name, version),
        }
    }

    /// A view answers by name and lists in the order the names sort in,
    /// whatever order the definitions were read in.
    #[test]
    fn a_view_answers_by_name_and_lists_sorted() {
        let view = SchemaView::new(7, vec![entry("b", "b", "2"), entry("a", "a", "1")]);
        assert_eq!(view.get("a").unwrap().version_id, "1");
        assert_eq!(view.get("b").unwrap().version_id, "2");
        assert!(view.get("missing").is_none());
        assert_eq!(view.names(), vec!["a".to_string(), "b".to_string()]);
    }

    /// A view answers the name a collection is registered under, not the name
    /// its definition carries: a placeholder rename keeps the registered name
    /// while the definition's changes, and a lookup of the registered name
    /// must still find it and list it.
    #[test]
    fn a_view_answers_the_registered_name_not_the_definitions() {
        let view = SchemaView::new(8, vec![entry("Users", "Actors", "3")]);
        let found = view.get("Users").expect("the registered name answers");
        assert_eq!(found.name, "Actors", "the definition keeps its own name");
        assert!(
            view.get("Actors").is_none(),
            "the definition's name is no key"
        );
        assert_eq!(view.names(), vec!["Users".to_string()]);
    }

    /// A cache keyed on one version never answers another: a lookup for a
    /// version it does not hold misses rather than serving what it holds.
    #[test]
    fn a_cache_never_answers_another_version() {
        let views = SchemaViews::new();
        let kept = Arc::new(SchemaView::new(3, vec![entry("a", "a", "1")]));
        views.current.store(Some(kept));
        let hit = views
            .current
            .peek(|view| view.as_ref().filter(|view| view.version == 3).cloned());
        assert!(hit.is_some());
        let miss = views
            .current
            .peek(|view| view.as_ref().filter(|view| view.version == 4).cloned());
        assert!(miss.is_none());
    }

    fn held(views: &SchemaViews) -> Option<u64> {
        views
            .current
            .peek(|view| view.as_ref().map(|view| view.version))
    }

    /// The cache is full at one view. A build for an older version than the
    /// one held is refused and counted, leaving the held view in place; a
    /// build for a newer version evicts it and is counted; a rebuild of the
    /// held version is neither.
    #[test]
    fn a_full_cache_refuses_older_and_evicts_for_newer() {
        let views = SchemaViews::new();
        views.publish(&Arc::new(SchemaView::new(5, vec![entry("a", "a", "5")])));
        assert_eq!(held(&views), Some(5));
        assert_eq!((views.replacement_count(), views.refusal_count()), (0, 0));

        views.publish(&Arc::new(SchemaView::new(3, vec![entry("a", "a", "3")])));
        assert_eq!(
            held(&views),
            Some(5),
            "an older build evicted the newer view"
        );
        assert_eq!((views.replacement_count(), views.refusal_count()), (0, 1));

        views.publish(&Arc::new(SchemaView::new(5, vec![entry("a", "a", "5")])));
        assert_eq!((views.replacement_count(), views.refusal_count()), (0, 1));

        views.publish(&Arc::new(SchemaView::new(6, vec![entry("a", "a", "6")])));
        assert_eq!(held(&views), Some(6));
        assert_eq!((views.replacement_count(), views.refusal_count()), (1, 1));
        let answered = views
            .current
            .peek(|view| view.as_ref().and_then(|view| view.get("a")))
            .unwrap();
        assert_eq!(
            answered.version_id, "6",
            "the cache holds more than one view"
        );
    }
}
