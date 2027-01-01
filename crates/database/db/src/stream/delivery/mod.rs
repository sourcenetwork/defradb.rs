//! Subscription delivery as a frame sequence.
//!
//! A delivery stream sends, in this order: [`DeliveryFrame::Ready`] once the
//! subscription is open, a [`DeliveryFrame::Data`] for each result, at most
//! one [`DeliveryFrame::Error`] or [`DeliveryFrame::ResyncRequired`] that ends
//! the results, and [`DeliveryFrame::Complete`] last. A subscription refused
//! at open sends its [`DeliveryFrame::Error`] instead of `Ready`, and closing
//! sends `Complete` at once. [`graphql`](fn@graphql) delivers a GraphQL
//! subscription and [`events`](fn@events) the node's event bus.

mod event_bus;
mod graphql;

use defra_core::thread_bounds::MaybeBoxFuture;
use query::executor::{QueryRequest, QueryResponse};

pub use event_bus::events;
pub use graphql::{graphql, refused_open, SubscriptionRequest};

/// One frame of a delivery stream.
#[derive(Debug, Clone, PartialEq)]
pub enum DeliveryFrame<T> {
    /// The subscription is open; results follow.
    Ready,
    /// One result.
    Data(T),
    /// A result that failed; no result follows it.
    Error(T),
    /// The stream lost results it cannot recover; the subscriber reopens and
    /// reads the current state. No result follows it.
    ResyncRequired,
    /// The stream's last frame.
    Complete,
}

/// Runs the queries a GraphQL delivery makes, in the surface's request
/// context for the subscriber.
pub trait DeliveryQuery {
    /// Run `request` for the subscriber.
    fn run(&self, request: QueryRequest) -> MaybeBoxFuture<'_, QueryResponse>;
}

/// Decides whether the subscriber may observe an event about a document.
pub trait EventVisibility {
    /// Whether the subscriber may observe an event about `doc_id` in the
    /// collection (or collection version) `collection_id`. An empty `doc_id`
    /// is a collection-level event.
    fn can_observe<'call>(
        &'call self,
        collection_id: &'call str,
        doc_id: &'call str,
    ) -> MaybeBoxFuture<'call, bool>;
}

#[cfg(test)]
#[path = "../../../tests/stream/delivery.rs"]
mod tests;

#[cfg(test)]
#[path = "../../../tests/stream/delivery_roots.rs"]
mod root_tests;
