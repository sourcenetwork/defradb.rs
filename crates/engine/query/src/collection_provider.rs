//! Collection provider trait for schema resolution.

use async_trait::async_trait;
use rapidhash::RapidHashMap;
use schema::{CollectionVersion, PolicyDescription};
use std::sync::Arc;
use storage::corekv::MaybeSendSync;

use crate::error::Result;

/// What a provider's view of the collections depends on, for a provider
/// with no committed epoch, such as a transaction's: equal stamps read from
/// one provider mean the collections it lists and returns are unchanged.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ViewStamp([u64; 4]);

impl ViewStamp {
    /// A transaction's own stamp (`DbTxn::view_stamp`) beside the epoch of
    /// the committed collections it can also read.
    pub fn new(transaction: [u64; 3], epoch: u64) -> Self {
        let [serial, generation, writes] = transaction;
        Self([serial, generation, writes, epoch])
    }
}

/// A provider's schema epoch and the counter it was read from. The two
/// counters are unrelated numbers: equal values from different counters say
/// nothing about the collections behind them, so a cache keyed on an epoch
/// keys on both parts.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SchemaEpoch {
    /// The epoch of a process-wide collection cache (`DB::schema_epoch`):
    /// it advances on every swap of the cache and starts again at zero when
    /// the process does.
    Process(u64),
    /// The committed schema version a snapshot reads from the store
    /// (`SCHEMA_VERSION_KEY`): every catalog write advances it, and it
    /// survives a restart.
    Committed(u64),
}

/// Trait for resolving collection schemas by name.
#[cfg_attr(not(target_arch = "wasm32"), async_trait)]
#[cfg_attr(target_arch = "wasm32", async_trait(?Send))]
pub trait CollectionProvider: MaybeSendSync {
    /// Get a collection schema by name.
    async fn get_collection(&self, name: &str) -> Result<Option<Arc<CollectionVersion>>>;

    /// List all collection names.
    async fn list_collections(&self) -> Result<Vec<String>>;

    /// A monotonic epoch identifying the provider's current schema view, when
    /// the provider can prove one: equal epochs mean the visible collection
    /// set is unchanged. `None` (the default) means no such proof exists and
    /// cached schemas must not be reused on its basis, as for a transaction
    /// that can see uncommitted schema changes no committed epoch describes.
    fn schema_epoch(&self) -> Option<SchemaEpoch> {
        None
    }

    /// For a provider with no epoch, a stamp that changes whenever the
    /// collections it lists or returns can, read before them. `None` (the
    /// default) means it cannot tell, and its view is materialized again.
    fn view_stamp(&self) -> Option<ViewStamp> {
        None
    }

    /// Resolve an active collection schema by its stable `collection_id`
    /// without scanning unrelated collections.
    async fn get_collection_by_collection_id(
        &self,
        collection_id: &str,
    ) -> Result<Option<Arc<CollectionVersion>>> {
        let _ = collection_id;
        Ok(None)
    }

    /// Resolve a collection by its (schema) version id, **including inactive
    /// versions**. This is required by ACP-gated paths (e.g. `_commits`) that
    /// must resolve the collection a historical block was authored under — after
    /// a schema migration, older blocks carry a now-inactive version id. The
    /// default returns `None`; callers must fail closed on `None`.
    async fn get_collection_by_version_id(
        &self,
        version_id: &str,
    ) -> Result<Option<Arc<CollectionVersion>>> {
        let _ = version_id;
        Ok(None)
    }

    /// The policy that governs `version` through its collection's active
    /// version. Historical blocks name the version that created them, so a
    /// binding made later is visible only by resolving the active version.
    async fn effective_policy_for_version(
        &self,
        version: &CollectionVersion,
    ) -> Result<Option<PolicyDescription>> {
        Ok(version.policy.clone())
    }
}

/// Keep the selected fields but use the policy governing the collection at
/// the provider's snapshot. The cached version must keep its own policy.
pub(crate) async fn with_effective_policy(
    provider: &dyn CollectionProvider,
    mut pinned: Arc<CollectionVersion>,
) -> Result<Arc<CollectionVersion>> {
    if let Some(effective) = provider.effective_policy_for_version(&pinned).await? {
        if pinned.policy.as_ref() != Some(&effective) {
            Arc::make_mut(&mut pinned).policy = Some(effective);
        }
    }
    Ok(pinned)
}

/// Static collection provider for tests and backward compatibility.
pub struct StaticCollectionProvider {
    collections: RapidHashMap<String, Arc<CollectionVersion>>,
}

impl StaticCollectionProvider {
    /// Create from a list of collection schemas.
    pub fn new(collections: Vec<CollectionVersion>) -> Self {
        let map = collections
            .into_iter()
            .map(|c| (c.name.clone(), Arc::new(c)))
            .collect();
        Self { collections: map }
    }

    /// Create from an existing RapidHashMap.
    pub fn from_map(collections: RapidHashMap<String, Arc<CollectionVersion>>) -> Self {
        Self { collections }
    }
}

#[cfg_attr(not(target_arch = "wasm32"), async_trait)]
#[cfg_attr(target_arch = "wasm32", async_trait(?Send))]
impl CollectionProvider for StaticCollectionProvider {
    async fn get_collection(&self, name: &str) -> Result<Option<Arc<CollectionVersion>>> {
        Ok(self.collections.get(name).cloned())
    }

    async fn get_collection_by_collection_id(
        &self,
        collection_id: &str,
    ) -> Result<Option<Arc<CollectionVersion>>> {
        Ok(self
            .collections
            .values()
            .find(|c| c.collection_id == collection_id)
            .cloned())
    }

    async fn list_collections(&self) -> Result<Vec<String>> {
        Ok(self.collections.keys().cloned().collect())
    }

    /// A static set never changes, so any constant epoch is proof.
    fn schema_epoch(&self) -> Option<SchemaEpoch> {
        Some(SchemaEpoch::Process(0))
    }

    async fn get_collection_by_version_id(
        &self,
        version_id: &str,
    ) -> Result<Option<Arc<CollectionVersion>>> {
        Ok(self
            .collections
            .values()
            .find(|c| c.version_id == version_id)
            .cloned())
    }

    async fn effective_policy_for_version(
        &self,
        version: &CollectionVersion,
    ) -> Result<Option<PolicyDescription>> {
        Ok(self
            .collections
            .values()
            .find(|collection| {
                collection.collection_id == version.collection_id && collection.is_active
            })
            .and_then(|collection| collection.policy.clone())
            .or_else(|| version.policy.clone()))
    }
}
