//! Whether a subscriber may observe a document event.

use defra_core::thread_bounds::{MaybeBoxFuture, MaybeSendSync};
use defra_core::RequestContext;
use identity::Did;
use query::executor::QueryRequest;
use query::subscription::response_has_data;

use super::collections::DeliveryCollections;
use super::{DeliveryQuery, EventVisibility};

/// Decides whether the subscriber may observe an event about a document,
/// querying as the subscriber and resolving the event's collection through the
/// surface.
pub struct DocumentVisibility<Q, C> {
    queries: Q,
    collections: Option<C>,
    identity: Option<Did>,
    context: RequestContext,
    acp_enabled: bool,
}

impl<Q, C> DocumentVisibility<Q, C> {
    /// `queries` runs each visibility query as the subscriber; `collections`
    /// resolves the event's collection, and without one the answer is whether
    /// document ACP is off.
    pub fn new(
        queries: Q,
        collections: Option<C>,
        identity: Option<Did>,
        context: RequestContext,
        acp_enabled: bool,
    ) -> Self {
        Self {
            queries,
            collections,
            identity,
            context,
            acp_enabled,
        }
    }
}

impl<Q, C> DocumentVisibility<Q, C>
where
    Q: DeliveryQuery,
    C: DeliveryCollections,
{
    async fn can_observe_document_event(
        &self,
        collection_id: &str,
        doc_id: &str,
    ) -> crate::Result<bool> {
        let Some(collections) = &self.collections else {
            // Without collection metadata we cannot safely prove visibility.
            return Ok(!self.acp_enabled);
        };

        // The version lookup reads the store for a version the cache does not
        // hold: only when the ID is not a known collection's.
        let collection = match collections.find_collection_by_id(collection_id).await? {
            Some(collection) => Some(collection),
            None => {
                collections
                    .get_collection_by_version_id(collection_id)
                    .await?
            }
        };

        // An unknown collection could be a chunk one, which is gated even without ACP.
        let Some(collection) = collection else {
            return Ok(false);
        };

        // The active version's policy governs what an older one wrote. A
        // collection without an active version is gated.
        let active = collections
            .find_collection_by_id(&collection.collection_id)
            .await?;
        let active_is_gated = active
            .as_ref()
            .is_none_or(schema::CollectionVersion::reads_are_gated);
        // A chunk is gated by its parent even without ACP.
        let gated = if self.acp_enabled {
            collection.reads_are_gated() || active_is_gated
        } else {
            collection.chunk_of.is_some()
        };
        let collection = active.unwrap_or(collection);
        if !gated {
            return Ok(true);
        }

        let subject_doc_id = if doc_id.is_empty() {
            None
        } else {
            Some(doc_id)
        };

        // A name that is not a GraphQL name is not read with: the probe is
        // written as query text.
        if !schema::is_name(&collection.name) {
            return Ok(false);
        }

        if let Some(subject_doc_id) = subject_doc_id {
            let query = format!(
                "query {{ {}(docID: {}) {{ _docID }} }}",
                collection.name,
                query::documents::quoted(subject_doc_id)
            );
            let request = QueryRequest::new(query)
                .with_identity(self.identity.clone())
                .with_context(self.context.clone());
            let response = self.queries.run(request).await;

            return Ok(response_has_data(&response));
        }

        if !collection.is_branchable {
            return Ok(false);
        }

        let query = format!(r#"query {{ {}(limit: 1) {{ _docID }} }}"#, collection.name);
        let request = QueryRequest::new(query)
            .with_identity(self.identity.clone())
            .with_context(self.context.clone());
        let response = self.queries.run(request).await;

        Ok(response_has_data(&response))
    }
}

impl<Q, C> EventVisibility for DocumentVisibility<Q, C>
where
    Q: DeliveryQuery + MaybeSendSync,
    C: DeliveryCollections + MaybeSendSync,
{
    fn can_observe<'call>(
        &'call self,
        collection_id: &'call str,
        doc_id: &'call str,
    ) -> MaybeBoxFuture<'call, bool> {
        Box::pin(async move {
            self.can_observe_document_event(collection_id, doc_id)
                .await
                .unwrap_or(false)
        })
    }
}
