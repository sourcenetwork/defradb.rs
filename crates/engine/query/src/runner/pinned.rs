//! A collection provider that answers one selected collection version for
//! its name, active or not, so a request working through that version
//! validates and plans against its fields (`proofs/tla/VersionPin.tla`).

use std::sync::Arc;

use async_trait::async_trait;
use schema::{CollectionVersion, PolicyDescription};

use crate::collection_provider::{with_effective_policy, CollectionProvider, SchemaEpoch};
use crate::error::Result;

/// `inner`, except that the version `version_id` names answers lookups of
/// its own collection's name or ID.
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
            return with_effective_policy(self.inner.as_ref(), pinned)
                .await
                .map(Some);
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
            return with_effective_policy(self.inner.as_ref(), pinned)
                .await
                .map(Some);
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
