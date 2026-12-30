//! Delivery of a GraphQL subscription.

use std::future::Future;

use defra_core::RequestContext;
use futures::Stream;
use identity::Did;
use query::executor::{QueryRequest, QueryResponse, QueryResponseError};
use query::subscription::{
    open_failure, refuse_subscription_text, response_has_data, subscription_accepts_collection,
    subscription_accepts_doc_id, subscription_accepts_origin, subscription_doc_ids_with_limits,
    subscription_to_scoped_query_with_limits, OpenFailure,
};
use query::QueryLimits;

use super::{DeliveryFrame, DeliveryQuery};
use crate::stream::unless_closing;

/// A subscription and the subscriber it runs for.
pub struct SubscriptionRequest {
    /// The GraphQL subscription.
    pub query: String,
    /// The operation to run when `query` holds more than one.
    pub operation_name: Option<String>,
    /// The subscription's variables.
    pub variables: Option<serde_json::Value>,
    /// The subscriber's identity.
    pub identity: Option<Did>,
    /// The subscriber's request context, with its bearer: every query the
    /// delivery runs presents it. Its origin tag, when it has one, skips the
    /// updates requests sent with the same tag made.
    pub context: RequestContext,
    /// The node's query limits.
    pub limits: QueryLimits,
    /// The stable ID of the collection the root selection reads, resolved
    /// once when the stream opens (see
    /// [`subscription_collection_filter`](query::subscription::subscription_collection_filter)):
    /// an update of any other collection is skipped before its query. `None`,
    /// for a shape that names no collection, a view, or a collection that
    /// could not be resolved, skips nothing.
    pub collection_id: Option<String>,
}

impl SubscriptionRequest {
    /// `query` as one of this subscriber's requests.
    fn request(&self, query: String) -> QueryRequest {
        let mut request = QueryRequest::new(query).with_context(self.context.clone());
        if self.identity.is_some() {
            request = request.with_identity(self.identity.clone());
        }
        if let Some(operation_name) = &self.operation_name {
            request = request.with_operation_name(operation_name.clone());
        }
        if let Some(variables) = &self.variables {
            request = request.with_variables(variables.clone());
        }
        request
    }
}

/// The frames that answer the subscription `query` when its text is refused
/// (an unsupported root shape, a fragment chain nested too deep), or `None`
/// when it may open. This
/// needs no node state, so a caller asks it first, before it decides the
/// request's access, subscribes to update events or looks anything up: the
/// refusal sends its [`DeliveryFrame::Error`] then completes, without a query.
/// What only a query can refuse (a missing collection, a filter naming an
/// unknown field) is refused by the open query [`graphql`] runs.
pub fn refused_open(
    query: &str,
    variables: Option<&serde_json::Value>,
    operation_name: Option<&str>,
    limits: QueryLimits,
) -> Option<impl Stream<Item = DeliveryFrame<QueryResponse>>> {
    refuse_subscription_text(query, variables, operation_name, limits)
        .err()
        .map(|error| {
            futures::stream::iter([
                DeliveryFrame::Error(QueryResponse::error(QueryResponseError::from_query_error(
                    error,
                ))),
                DeliveryFrame::Complete,
            ])
        })
}

/// Deliver `request` from `subscription`, which the caller subscribed to
/// update events before it calls this, so no update committed after the
/// subscription was registered is lost. Dropping `subscription`, as the stream
/// ending or its consumer going away does, takes it off the bus. The caller
/// has asked [`refused_open`] first. Each update runs the subscription
/// scoped to the changed document through `queries`, unless the update
/// carries the subscriber's own origin tag or comes from a collection other
/// than [`SubscriptionRequest::collection_id`]: those are skipped before any
/// query.
///
/// The request first runs once as a plain request: one it refuses as invalid
/// (a filter naming an unknown field) sends its [`DeliveryFrame::Error`] and
/// completes; one that passes, or fails for a reason that may pass later,
/// sends [`DeliveryFrame::Ready`]. A lost update ends the results with
/// [`DeliveryFrame::ResyncRequired`], a failed result with its
/// [`DeliveryFrame::Error`]; an empty result (one document authorization
/// filtered) sends nothing. It checks for lost updates before every message
/// and again when the queue ends, so a loss recorded after the last message
/// was taken, just before the queue closed, is not reported as a complete
/// stream. `closing` completes the stream at once, also while a query is
/// pending.
pub fn graphql<Q, C>(
    mut subscription: events::Subscription,
    request: SubscriptionRequest,
    closing: C,
    queries: Q,
) -> impl Stream<Item = DeliveryFrame<QueryResponse>>
where
    Q: DeliveryQuery,
    C: Future<Output = ()>,
{
    let doc_ids = subscription_doc_ids_with_limits(
        &request.query,
        request.variables.as_ref(),
        request.operation_name.as_deref(),
        request.limits,
    );
    async_stream::stream! {
        let mut closing = std::pin::pin!(closing);
        let open = async {
            queries.run(request.request(request.query.clone())).await
        };
        let ready = match unless_closing(closing.as_mut(), open).await {
            None => false,
            Some(response) => match open_failure(&response) {
                None => true,
                // A check that may pass later does not end the stream, unlike
                // Go's: the next update runs the query again.
                Some(OpenFailure::Transient(error)) => {
                    tracing::warn!(%error, "GraphQL subscription open check failed transiently; keeping the stream");
                    true
                }
                Some(OpenFailure::Invalid(_)) => {
                    yield DeliveryFrame::Error(QueryResponse { data: None, ..response });
                    false
                }
            },
        };
        if ready {
            yield DeliveryFrame::Ready;
            'deliver: loop {
                // `None` once closing wins the race; `Some(None)` when the
                // queue ended.
                let received = unless_closing(closing.as_mut(), subscription.recv()).await;
                let Some(message) = received else {
                    break;
                };
                // A loss recorded since the last message, or after the last one
                // and before the queue ended, is still a loss the subscriber must
                // resync for: it is checked on every step, the queue's end
                // included.
                let dropped = subscription.check_and_reset_dropped();
                if dropped != 0 {
                    tracing::warn!(dropped, "GraphQL subscription lost updates; ending stream for resynchronization");
                    yield DeliveryFrame::ResyncRequired;
                    break;
                }
                let Some(message) = message else {
                    break;
                };
                let Some(update) = message.as_update() else {
                    continue;
                };
                if !subscription_accepts_origin(request.context.origin(), update.origin.as_deref()) {
                    continue;
                }
                // The stable ID: a chunk rebuild and a merge carry a version
                // ID in `collection_id`.
                if !subscription_accepts_collection(
                    request.collection_id.as_deref(),
                    update.observation_collection_id(),
                ) {
                    continue;
                }
                if !subscription_accepts_doc_id(doc_ids.as_deref(), &update.doc_id) {
                    continue;
                }
                let scoped = match subscription_to_scoped_query_with_limits(
                    &request.query,
                    &update.doc_id,
                    update.commit().map(ToString::to_string).as_deref(),
                    request.operation_name.as_deref(),
                    request.limits,
                ) {
                    Ok(query) => query,
                    Err(error) => {
                        tracing::warn!(error = %error, "failed to scope subscription query");
                        break 'deliver;
                    }
                };
                let Some(response) = unless_closing(closing.as_mut(), queries.run(request.request(scoped))).await else {
                    break;
                };
                // Empty successful results may be filtered by document authorization.
                if !response.has_errors() && !response_has_data(&response) {
                    continue;
                }
                if response.has_errors() {
                    yield DeliveryFrame::Error(response);
                    break;
                }
                yield DeliveryFrame::Data(response);
            }
        }
        yield DeliveryFrame::Complete;
    }
}
