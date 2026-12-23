//! Collection lookups the delivery streams resolve events and subscriptions
//! with.

use query::subscription::{
    subscription_collection_filter, subscription_collection_name_with_limits,
};
use query::QueryLimits;

/// Collection lookups a surface gives a delivery stream.
#[cfg_attr(not(target_arch = "wasm32"), async_trait::async_trait)]
#[cfg_attr(target_arch = "wasm32", async_trait::async_trait(?Send))]
pub trait DeliveryCollections: defra_core::thread_bounds::MaybeSendSync {
    /// Find the active collection `name` names.
    async fn find_collection_by_name(
        &self,
        name: &str,
    ) -> crate::Result<Option<schema::CollectionVersion>>;

    /// Find a collection by its collection ID.
    async fn find_collection_by_id(
        &self,
        collection_id: &str,
    ) -> crate::Result<Option<schema::CollectionVersion>>;

    /// Get a collection by version ID, searching both cache and storage.
    async fn get_collection_by_version_id(
        &self,
        version_id: &str,
    ) -> crate::Result<Option<schema::CollectionVersion>>;
}

/// The stable ID of the collection a subscription's plain root selection
/// reads, resolved once when the stream opens, so the delivery skips another
/// collection's update before its query. `None`, for every other shape, a
/// view, or a name the lookup cannot resolve, skips nothing: a lookup that
/// fails is traced, and the stream keeps every update rather than going
/// silent.
pub async fn subscription_collection_id<C>(
    collections: Option<&C>,
    query: &str,
    variables: Option<&serde_json::Value>,
    operation_name: Option<&str>,
    limits: QueryLimits,
) -> Option<String>
where
    C: DeliveryCollections + ?Sized,
{
    let name = subscription_collection_name_with_limits(query, variables, operation_name, limits)?;
    match collections?.find_collection_by_name(&name).await {
        Ok(found) => found.as_ref().and_then(subscription_collection_filter),
        Err(error) => {
            tracing::warn!(%error, %name, "GraphQL subscription could not resolve its collection; handling every update");
            None
        }
    }
}
