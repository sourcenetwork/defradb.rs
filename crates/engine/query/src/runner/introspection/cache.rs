//! GraphQL introspection schema cache.
//!
//! A cache keyed on a provider's schema epoch (`SchemaEpoch`), which names
//! the counter it was read from: the process-wide cache's epoch, which starts
//! from zero at startup, or the committed schema version in the store, which
//! survives a restart. The two count unrelated things, so each has its own
//! head slot, and a value from one never serves a build made for the other.
//! The newest build per slot is published whole through an `Atom`, so a
//! reader never waits, and a build for an older epoch never replaces a newer
//! one.
//!
//! A provider with no epoch, such as a transaction's, can see uncommitted
//! schema changes that no committed epoch describes. Its build is kept with
//! the exact collections it was built from, and served again only for an
//! equal list: the schema is a function of that list alone, so a reuse is
//! the build it saves. A provider that stamps its view (`view_stamp`) also
//! keeps the build under the stamp it read before listing, and an equal
//! stamp serves it without listing or loading a collection.
//!
//! Identity is not part of the key because introspection takes no identity
//! and its output is not ACP-filtered. If that changes, identity must join
//! the key.

use std::sync::Arc;

use kovan::Atom;
use schema::CollectionVersion;

use crate::collection_provider::{SchemaEpoch, ViewStamp};

use super::schema_builder::IntrospectionSchema;

type CachedSchema = Arc<IntrospectionSchema>;

/// A schema, the collections it was built from, in build order, and the
/// stamp of the view they were listed from, when it is still that view's.
struct ViewBuild {
    stamp: Option<ViewStamp>,
    collections: Vec<Arc<CollectionVersion>>,
    schema: CachedSchema,
}

/// One built schema per epoch counter, keyed by the epoch it was built for,
/// and one keyed by the collections it was built from.
pub(crate) struct IntrospectionSchemaCache {
    enabled: bool,
    /// Keyed by `SchemaEpoch::Process`.
    process_head: Atom<Option<(u64, CachedSchema)>>,
    /// Keyed by `SchemaEpoch::Committed`.
    committed_head: Atom<Option<(u64, CachedSchema)>>,
    view: Atom<Option<Arc<ViewBuild>>>,
    #[cfg(test)]
    builds: std::sync::atomic::AtomicU64,
}

impl IntrospectionSchemaCache {
    pub(crate) fn new(enabled: bool) -> Self {
        Self {
            enabled,
            process_head: Atom::new(None),
            committed_head: Atom::new(None),
            view: Atom::new(None),
            #[cfg(test)]
            builds: std::sync::atomic::AtomicU64::new(0),
        }
    }

    pub(crate) fn enabled(&self) -> bool {
        self.enabled
    }

    /// The head slot `epoch`'s counter keys, and its value there.
    fn head(&self, epoch: SchemaEpoch) -> (&Atom<Option<(u64, CachedSchema)>>, u64) {
        match epoch {
            SchemaEpoch::Process(value) => (&self.process_head, value),
            SchemaEpoch::Committed(value) => (&self.committed_head, value),
        }
    }

    pub(crate) fn head_get(&self, epoch: SchemaEpoch) -> Option<CachedSchema> {
        let (head, epoch) = self.head(epoch);
        head.peek(|head| match head {
            Some((built, schema)) if *built == epoch => Some(schema.clone()),
            _ => None,
        })
    }

    /// Publishes `schema`, built at `epoch`, unless a build for a newer epoch
    /// of the same counter is published already: epochs only grow, so the
    /// older build could never be served again.
    pub(crate) fn head_put(&self, epoch: SchemaEpoch, schema: CachedSchema) {
        let (head, epoch) = self.head(epoch);
        head.rcu(|head| match head {
            Some((newer, _)) if *newer > epoch => head.clone(),
            _ => Some((epoch, schema.clone())),
        });
    }

    /// The schema kept for the view stamped `stamp`.
    pub(crate) fn view_stamped(&self, stamp: ViewStamp) -> Option<CachedSchema> {
        self.view.peek(|view| match view {
            Some(build) if build.stamp == Some(stamp) => Some(build.schema.clone()),
            _ => None,
        })
    }

    /// The schema built from exactly `collections`, in this order.
    pub(crate) fn view_get(&self, collections: &[Arc<CollectionVersion>]) -> Option<CachedSchema> {
        self.view.peek(|view| match view {
            Some(build) if build.collections.as_slice() == collections => {
                Some(build.schema.clone())
            }
            _ => None,
        })
    }

    /// Keeps `schema`, built from `collections`, which were listed from the
    /// view stamped `stamp`, in place of the last one.
    pub(crate) fn view_put(
        &self,
        stamp: Option<ViewStamp>,
        collections: Vec<Arc<CollectionVersion>>,
        schema: CachedSchema,
    ) {
        self.view.store(Some(Arc::new(ViewBuild {
            stamp,
            collections,
            schema,
        })));
    }

    pub(crate) fn note_build(&self) {
        #[cfg(test)]
        self.builds
            .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    }

    /// How many schema builds have run, for tests that assert the cache is
    /// serving rather than rebuilding.
    #[cfg(test)]
    pub(crate) fn build_count(&self) -> u64 {
        self.builds.load(std::sync::atomic::Ordering::Relaxed)
    }
}

impl Default for IntrospectionSchemaCache {
    fn default() -> Self {
        Self::new(true)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::error::Result;
    use crate::fetcher::CollectionProvider;
    use crate::runner::introspection::schema_model::{FieldDef, ObjectDef, TypeRef};
    use crate::test_utils::MockFetcher;
    use crate::{QueryRunner, StaticCollectionProvider};
    use async_trait::async_trait;
    use schema::CollectionVersion;
    use std::sync::Arc;

    fn users_collection(version: &str) -> CollectionVersion {
        CollectionVersion::new("Users", version, "users", vec![])
    }

    fn runner_with(enabled: bool, provider: Arc<dyn CollectionProvider>) -> QueryRunner {
        QueryRunner::with_provider(MockFetcher::new(), provider).with_introspection_cache(enabled)
    }

    const QUERY: &str = r#"{ __type(name: "Users") { name } }"#;

    /// A schema whose query type is named `name`, to tell builds apart.
    fn schema_named(name: &str) -> CachedSchema {
        let query = ObjectDef::new(name).field(FieldDef::new("ok", TypeRef::named("Boolean")));
        IntrospectionSchema::build(name, None, None)
            .register(query)
            .finish()
            .expect("a one-field schema builds")
    }

    /// The query type of the schema served at process epoch `epoch`.
    fn served(cache: &IntrospectionSchemaCache, epoch: u64) -> Option<&'static str> {
        served_at(cache, SchemaEpoch::Process(epoch))
    }

    fn served_at(cache: &IntrospectionSchemaCache, epoch: SchemaEpoch) -> Option<&'static str> {
        cache.head_get(epoch).map(|schema| {
            if schema.query_type() == "Newer" {
                "Newer"
            } else {
                "Older"
            }
        })
    }

    #[test]
    fn serves_only_the_epoch_it_was_built_for() {
        let cache = IntrospectionSchemaCache::new(true);
        assert!(cache.head_get(SchemaEpoch::Process(0)).is_none());

        cache.head_put(SchemaEpoch::Process(1), schema_named("Newer"));
        assert_eq!(served(&cache, 1), Some("Newer"));
        assert_eq!(served(&cache, 0), None);
        assert_eq!(served(&cache, 2), None);
    }

    /// The process epoch and the committed version count unrelated things: a
    /// build kept at one never answers the same number of the other, and a
    /// higher number of one never refuses a build of the other.
    #[test]
    fn one_counter_never_answers_or_refuses_for_the_other() {
        let cache = IntrospectionSchemaCache::new(true);
        cache.head_put(SchemaEpoch::Committed(47), schema_named("Newer"));
        assert_eq!(served(&cache, 47), None);

        cache.head_put(SchemaEpoch::Process(1), schema_named("Older"));
        assert_eq!(served(&cache, 1), Some("Older"));
        assert_eq!(served_at(&cache, SchemaEpoch::Committed(47)), Some("Newer"));
    }

    /// A slow build for an older epoch that finishes after a newer one must
    /// not evict it, or the newer epoch pays for a rebuild.
    #[test]
    fn an_older_build_never_replaces_a_newer_one() {
        let cache = IntrospectionSchemaCache::new(true);
        cache.head_put(SchemaEpoch::Process(5), schema_named("Newer"));
        cache.head_put(SchemaEpoch::Process(3), schema_named("Older"));

        assert_eq!(served(&cache, 5), Some("Newer"));
        assert_eq!(served(&cache, 3), None);

        cache.head_put(SchemaEpoch::Process(6), schema_named("Older"));
        assert_eq!(served(&cache, 5), None);
        assert_eq!(served(&cache, 6), Some("Older"));
    }

    #[test]
    fn builds_once_for_an_unchanged_view() {
        workers::block_on(async {
            let provider = Arc::new(StaticCollectionProvider::new(vec![users_collection("v1")]));
            let runner = runner_with(true, provider);

            let first = runner
                .execute_introspection(QUERY, None, None)
                .await
                .unwrap();
            let second = runner
                .execute_introspection(QUERY, None, None)
                .await
                .unwrap();

            assert_eq!(first, second);
            assert_eq!(runner.introspection_build_count(), 1);
        })
        .unwrap()
    }

    #[test]
    fn disabled_builds_every_time() {
        workers::block_on(async {
            let provider = Arc::new(StaticCollectionProvider::new(vec![users_collection("v1")]));
            let runner = runner_with(false, provider);

            runner
                .execute_introspection(QUERY, None, None)
                .await
                .unwrap();
            runner
                .execute_introspection(QUERY, None, None)
                .await
                .unwrap();

            assert_eq!(runner.introspection_build_count(), 2);
        })
        .unwrap()
    }

    /// A provider that cannot prove an epoch, like a transaction's. Content
    /// is swappable to model an uncommitted schema change, and every listing
    /// comes in the reverse order of the one before, as a hash set may list.
    struct EpochlessProvider {
        collections: Atom<Vec<Arc<CollectionVersion>>>,
        reverse: std::sync::atomic::AtomicBool,
    }

    impl EpochlessProvider {
        fn new(collections: Vec<CollectionVersion>) -> Self {
            Self {
                collections: Atom::new(collections.into_iter().map(Arc::new).collect()),
                reverse: std::sync::atomic::AtomicBool::new(false),
            }
        }

        fn set(&self, collections: Vec<CollectionVersion>) {
            self.collections
                .store(collections.into_iter().map(Arc::new).collect());
        }
    }

    #[cfg_attr(not(target_arch = "wasm32"), async_trait)]
    #[cfg_attr(target_arch = "wasm32", async_trait(?Send))]
    impl CollectionProvider for EpochlessProvider {
        async fn get_collection(&self, name: &str) -> Result<Option<Arc<CollectionVersion>>> {
            Ok(self
                .collections
                .load()
                .iter()
                .find(|c| c.name == name)
                .cloned())
        }

        async fn list_collections(&self) -> Result<Vec<String>> {
            let mut names: Vec<String> = self
                .collections
                .load()
                .iter()
                .map(|c| c.name.clone())
                .collect();
            if self
                .reverse
                .fetch_xor(true, std::sync::atomic::Ordering::Relaxed)
            {
                names.reverse();
            }
            Ok(names)
        }
    }

    /// No epoch: an unchanged view is built once, and a schema change
    /// mid-stream is always visible.
    #[test]
    fn epochless_provider_rebuilds_only_when_its_view_changes() {
        workers::block_on(async {
            let provider = Arc::new(EpochlessProvider::new(vec![users_collection("v1")]));
            let runner = runner_with(true, provider.clone());

            runner
                .execute_introspection(QUERY, None, None)
                .await
                .unwrap();
            runner
                .execute_introspection(QUERY, None, None)
                .await
                .unwrap();
            assert_eq!(runner.introspection_build_count(), 1);

            provider.set(vec![users_collection("v2")]);
            runner
                .execute_introspection(QUERY, None, None)
                .await
                .unwrap();
            assert_eq!(runner.introspection_build_count(), 2);
        })
        .unwrap()
    }

    /// One view listed in two orders is one view.
    #[test]
    fn epochless_listing_order_is_not_a_change() {
        workers::block_on(async {
            let provider = Arc::new(EpochlessProvider::new(vec![
                users_collection("v1"),
                CollectionVersion::new("Books", "b1", "books", vec![]),
            ]));
            let runner = runner_with(true, provider);

            runner
                .execute_introspection(QUERY, None, None)
                .await
                .unwrap();
            runner
                .execute_introspection(QUERY, None, None)
                .await
                .unwrap();
            assert_eq!(runner.introspection_build_count(), 1);
        })
        .unwrap()
    }

    #[test]
    fn disabled_epochless_builds_every_time() {
        workers::block_on(async {
            let provider = Arc::new(EpochlessProvider::new(vec![users_collection("v1")]));
            let runner = runner_with(false, provider);

            runner
                .execute_introspection(QUERY, None, None)
                .await
                .unwrap();
            runner
                .execute_introspection(QUERY, None, None)
                .await
                .unwrap();
            assert_eq!(runner.introspection_build_count(), 2);
        })
        .unwrap()
    }

    /// A provider with a fixed epoch, as `DbCollectionProvider` (process) and
    /// a read-only `TxnCollectionProvider` (committed) report.
    struct FixedEpochProvider {
        epoch: SchemaEpoch,
        collections: Vec<Arc<CollectionVersion>>,
    }

    impl FixedEpochProvider {
        fn new(epoch: SchemaEpoch, collections: Vec<CollectionVersion>) -> Arc<Self> {
            Arc::new(Self {
                epoch,
                collections: collections.into_iter().map(Arc::new).collect(),
            })
        }
    }

    #[cfg_attr(not(target_arch = "wasm32"), async_trait)]
    #[cfg_attr(target_arch = "wasm32", async_trait(?Send))]
    impl CollectionProvider for FixedEpochProvider {
        async fn get_collection(&self, name: &str) -> Result<Option<Arc<CollectionVersion>>> {
            Ok(self.collections.iter().find(|c| c.name == name).cloned())
        }

        async fn list_collections(&self) -> Result<Vec<String>> {
            Ok(self.collections.iter().map(|c| c.name.clone()).collect())
        }

        fn schema_epoch(&self) -> Option<SchemaEpoch> {
            Some(self.epoch)
        }
    }

    /// The type `__type(name: <name>)` answers, or `None` when the schema
    /// the runner served does not hold it.
    async fn served_type(runner: &QueryRunner, name: &str) -> Option<String> {
        let query = format!(r#"{{ __type(name: "{name}") {{ name }} }}"#);
        let result = runner
            .execute_introspection(&query, None, None)
            .await
            .unwrap();
        result["__type"]["name"].as_str().map(str::to_string)
    }

    /// A restarted node: the store's committed version is 47 while the
    /// process epoch starts again at 1. A read-only transaction's build at
    /// committed 47 must neither refuse the node's builds at process 1..46
    /// nor be served to the node once its process epoch reaches 47.
    #[test]
    fn a_committed_build_is_never_served_to_a_process_epoch() {
        workers::block_on(async {
            let books = CollectionVersion::new("Books", "b1", "books", vec![]);
            let node = runner_with(
                true,
                FixedEpochProvider::new(SchemaEpoch::Process(1), vec![users_collection("v1")]),
            );
            let txn = node.with_collection_provider(FixedEpochProvider::new(
                SchemaEpoch::Committed(47),
                vec![books],
            ));
            assert_eq!(served_type(&txn, "Books").await.as_deref(), Some("Books"));

            assert_eq!(served_type(&node, "Users").await.as_deref(), Some("Users"));
            assert_eq!(served_type(&node, "Users").await.as_deref(), Some("Users"));
            assert_eq!(
                node.introspection_build_count(),
                2,
                "the node's build at process epoch 1 is kept beside the transaction's"
            );

            let later = node.with_collection_provider(FixedEpochProvider::new(
                SchemaEpoch::Process(47),
                vec![users_collection("v1")],
            ));
            assert_eq!(
                served_type(&later, "Users").await.as_deref(),
                Some("Users"),
                "process epoch 47 must not be served the transaction's committed-47 build"
            );
            assert_eq!(served_type(&later, "Books").await, None);
        })
        .unwrap()
    }
}
