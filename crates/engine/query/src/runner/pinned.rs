//! A collection provider that answers one selected collection version for
//! its name, active or not, so a request working through that version
//! validates and plans against its fields (`proofs/tla/VersionPin.tla`).

use std::sync::Arc;

use async_trait::async_trait;
use schema::{CollectionVersion, PolicyDescription};

use crate::collection_provider::{CollectionProvider, SchemaEpoch};
use crate::error::Result;

/// `inner`, except that the version `version_id` names answers lookups of
/// its own collection's name.
///
/// The version it answers carries the policy that governs its collection
/// through the active version, as `inner` resolves it, and never the pinned
/// record's own: a request pinned to a version older than a later `@policy`
/// binding must be authorized as the active version is
/// (`defra.acp.bind_existing`), so a retained, policy-less record can never
/// reach a plan as public.
pub(crate) struct PinnedProvider {
    inner: Arc<dyn CollectionProvider>,
    version_id: String,
}

impl PinnedProvider {
    pub(crate) fn new(inner: Arc<dyn CollectionProvider>, version_id: String) -> Self {
        Self { inner, version_id }
    }

    /// `pinned` carrying the policy that governs its collection, resolved
    /// through the active version at this request's snapshot.
    ///
    /// The pinned record is the version the request works through, and its
    /// fields are what the plan must see; only its policy is replaced. The
    /// provider resolves that policy through the collection's active version
    /// as this request's own transaction sees it -- a transaction provider
    /// reads the committed definition of its snapshot, the process-wide one
    /// the active version it caches -- so the policy and the rows come from
    /// one snapshot (house rules, "Read-only queries decide ACP at the same
    /// snapshot as their rows").
    async fn with_effective_policy(
        &self,
        pinned: Arc<CollectionVersion>,
    ) -> Result<Arc<CollectionVersion>> {
        let Some(effective) = self.inner.effective_policy_for_version(&pinned).await? else {
            return Ok(pinned);
        };
        if pinned.policy.as_ref() == Some(&effective) {
            return Ok(pinned);
        }
        // `Arc::make_mut` copies when another holder exists, and the cache
        // holds one, so this copy is the normal case: the plan needs a record
        // whose `policy` is the governing one and the cached record must keep
        // its own.
        let mut governed = pinned;
        Arc::make_mut(&mut governed).policy = Some(effective);
        Ok(governed)
    }
}

#[cfg_attr(not(target_arch = "wasm32"), async_trait)]
#[cfg_attr(target_arch = "wasm32", async_trait(?Send))]
impl CollectionProvider for PinnedProvider {
    async fn get_collection(&self, name: &str) -> Result<Option<Arc<CollectionVersion>>> {
        if let Some(pinned) = self
            .inner
            .get_collection_by_version_id(&self.version_id)
            .await?
            .filter(|version| version.name == name)
        {
            return self.with_effective_policy(pinned).await.map(Some);
        }
        self.inner.get_collection(name).await
    }

    async fn list_collections(&self) -> Result<Vec<String>> {
        self.inner.list_collections().await
    }

    /// No epoch: what this provider answers depends on the request, so a
    /// cache keyed by the schema epoch must not keep it.
    fn schema_epoch(&self) -> Option<SchemaEpoch> {
        None
    }

    async fn get_collection_by_collection_id(
        &self,
        collection_id: &str,
    ) -> Result<Option<Arc<CollectionVersion>>> {
        if let Some(pinned) = self
            .inner
            .get_collection_by_version_id(&self.version_id)
            .await?
            .filter(|version| version.collection_id == collection_id)
        {
            return Ok(Some(pinned));
        }
        self.inner
            .get_collection_by_collection_id(collection_id)
            .await
    }

    async fn get_collection_by_version_id(
        &self,
        version_id: &str,
    ) -> Result<Option<Arc<CollectionVersion>>> {
        self.inner.get_collection_by_version_id(version_id).await
    }

    async fn effective_policy_for_version(
        &self,
        version: &CollectionVersion,
    ) -> Result<Option<PolicyDescription>> {
        self.inner.effective_policy_for_version(version).await
    }
}
