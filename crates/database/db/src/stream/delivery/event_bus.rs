//! Delivery of the node's event bus.

use std::future::Future;

use futures::Stream;
use serde_json::{json, Value};

use super::{DeliveryFrame, EventVisibility};
use crate::stream::{next_unless_closing, unless_closing};

/// Deliver `subscription`'s events as JSON `{"name": …, "data": …}`, one
/// [`DeliveryFrame::Data`] each, after [`DeliveryFrame::Ready`]. A document
/// event the subscriber may not observe (`visibility` decides) is skipped, and
/// a replicator report keeps its details only when `replicators_visible`.
/// `closing` completes the stream at once, also while a visibility check is
/// pending.
pub fn events<V, C>(
    mut subscription: events::Subscription,
    closing: C,
    visibility: V,
    replicators_visible: bool,
) -> impl Stream<Item = DeliveryFrame<Value>>
where
    V: EventVisibility,
    C: Future<Output = ()>,
{
    async_stream::stream! {
        let mut closing = std::pin::pin!(closing);
        yield DeliveryFrame::Ready;
        while let Some(message) = next_unless_closing(closing.as_mut(), subscription.recv()).await {
            let event = if let Some(data) = message.as_topic_peer_event() {
                json!({
                    "name": "topic-peer-event",
                    "data": {
                        "peer_id": data.peer_id,
                        "topic": data.topic,
                        "event_type": data.event_type,
                    }
                })
            } else if let Some(update) = message.as_update() {
                let subject_doc_id = update.subject_doc_id.as_deref().unwrap_or(&update.doc_id);
                match unless_closing(closing.as_mut(), visibility.can_observe(&update.collection_id, subject_doc_id)).await {
                    None => break,
                    Some(false) => continue,
                    Some(true) => {}
                }
                json!({
                    "name": "update",
                    "data": {
                        "doc_id": update.doc_id,
                        "cid": update.cid.to_string(),
                        "collection_id": update.collection_id,
                        "block": hex::encode(&update.block),
                    }
                })
            } else if let Some(data) = message.as_merge_complete() {
                let subject_doc_id = data.subject_doc_id.as_deref().unwrap_or(&data.doc_id);
                match unless_closing(closing.as_mut(), visibility.can_observe(&data.collection_id, subject_doc_id)).await {
                    None => break,
                    Some(false) => continue,
                    Some(true) => {}
                }
                json!({
                    "name": "merge-complete",
                    "data": {
                        "doc_id": data.doc_id,
                        "cid": data.cid.to_string(),
                        "collection_id": data.collection_id,
                        "by_peer": data.by_peer,
                    }
                })
            } else if message.name == events::EventName::ReplicatorCompleted {
                let data = message
                    .as_replicator_completed()
                    .filter(|_| replicators_visible)
                    .map_or_else(
                        || json!({}),
                        |data| json!({
                            "peer_id": data.peer_id,
                            "collections": data.collections,
                            "skipped": data.skipped,
                            "error": data.error,
                        }),
                    );
                json!({
                    "name": "replicator-completed",
                    "data": data
                })
            } else {
                continue;
            };
            yield DeliveryFrame::Data(event);
        }
        yield DeliveryFrame::Complete;
    }
}
