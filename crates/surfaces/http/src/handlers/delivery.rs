//! Delivery frames as Server-Sent Events, and the HTTP adapters the core
//! delivery streams reach their surface through.

use std::convert::Infallible;
use std::sync::Arc;

use acp::nac::NodePermission;
use axum::response::sse::{Event, Sse};
use db::stream::delivery::{DeliveryCollections, DeliveryFrame, DeliveryQuery, EventVisibility};
use defra_core::thread_bounds::MaybeBoxFuture;
use futures::{Stream, StreamExt};
use query::executor::{QueryRequest, QueryResponse};
use serde::Serialize;

use crate::identity_extractor::ExtractIdentity;
use crate::query_context::{execute_with_resolved_context, resolve_dac_bypass};
use crate::router::{AppState, CollectionLookup};

/// `frames` as an SSE response: `event: next` with the JSON of each data or
/// error frame, and `event: complete` with `{}` last. Ready and
/// resync-required have no SSE event: a resync ends the stream, and the
/// client reopens it.
pub(crate) fn sse<S, T>(frames: S) -> Sse<impl Stream<Item = Result<Event, Infallible>>>
where
    S: Stream<Item = DeliveryFrame<T>> + Send + 'static,
    T: Serialize + Send + 'static,
{
    Sse::new(async_stream::stream! {
        let mut frames = std::pin::pin!(frames);
        while let Some(frame) = frames.next().await {
            let item = match frame {
                DeliveryFrame::Data(item) | DeliveryFrame::Error(item) => item,
                DeliveryFrame::Ready | DeliveryFrame::ResyncRequired => continue,
                DeliveryFrame::Complete => break,
            };
            match serde_json::to_string(&item) {
                Ok(json) => yield Ok(Event::default().event("next").data(json)),
                Err(error) => {
                    tracing::warn!(%error, "failed to serialize a subscription frame");
                    break;
                }
            }
        }
        yield Ok(Event::default().event("complete").data("{}"));
    })
}

/// The HTTP surface's collection lookup, as the core delivery's lookup.
pub(crate) struct LookupCollections(pub(crate) Arc<dyn CollectionLookup>);

#[async_trait::async_trait]
impl DeliveryCollections for LookupCollections {
    async fn find_collection_by_name(
        &self,
        name: &str,
    ) -> db::Result<Option<schema::CollectionVersion>> {
        self.0
            .find_collection_by_name(name)
            .await
            .map_err(|error| db::Error::other(error.to_string()))
    }

    async fn find_collection_by_id(
        &self,
        collection_id: &str,
    ) -> db::Result<Option<schema::CollectionVersion>> {
        self.0
            .find_collection_by_id(collection_id)
            .await
            .map_err(|error| db::Error::other(error.to_string()))
    }

    async fn get_collection_by_version_id(
        &self,
        version_id: &str,
    ) -> db::Result<Option<schema::CollectionVersion>> {
        self.0
            .get_collection_by_version_id(version_id)
            .await
            .map_err(|error| db::Error::other(error.to_string()))
    }
}

/// The event visibility the HTTP surface opened with: node permissions and
/// replicator details are fixed at open, as this surface always answered, and
/// document visibility runs per event as the subscriber.
pub(crate) struct FixedEventVisibility<V> {
    pub(crate) documents: V,
    pub(crate) replicators_visible: bool,
}

impl<V> EventVisibility for FixedEventVisibility<V>
where
    V: EventVisibility,
{
    fn can_observe<'call>(
        &'call self,
        collection_id: &'call str,
        doc_id: &'call str,
    ) -> MaybeBoxFuture<'call, bool> {
        self.documents.can_observe(collection_id, doc_id)
    }

    fn can_observe_node<'call>(
        &'call self,
        _permission: NodePermission,
    ) -> MaybeBoxFuture<'call, bool> {
        Box::pin(async { true })
    }

    fn replicator_details_visible<'call>(&'call self) -> MaybeBoxFuture<'call, bool> {
        let visible = self.replicators_visible;
        Box::pin(async move { visible })
    }
}

/// The queries a subscription or event stream runs, in its subscriber's
/// context.
pub(crate) struct SubscribedQueries {
    pub(crate) state: AppState,
    pub(crate) identity: ExtractIdentity,
    pub(crate) signing_config: Option<defra_core::signing::SigningConfig>,
    pub(crate) acting_did: Option<String>,
}

impl DeliveryQuery for SubscribedQueries {
    fn run(&self, request: QueryRequest) -> MaybeBoxFuture<'_, QueryResponse> {
        Box::pin(async move {
            let dac_bypass = resolve_dac_bypass(&self.state, &self.identity).await;
            execute_with_resolved_context(
                &self.state.edge,
                self.state.executor.clone(),
                request,
                self.signing_config.clone(),
                dac_bypass,
                self.acting_did.clone(),
            )
            .await
        })
    }
}
