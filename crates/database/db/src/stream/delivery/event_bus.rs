//! Delivery of the node's event bus.

use std::future::Future;

use acp::nac::NodePermission;
use futures::Stream;
use serde_json::{json, Value};

use super::{DeliveryFrame, EventVisibility};
use crate::stream::{next_unless_closing, unless_closing};

/// Deliver `subscription`'s events as JSON `{"name": …, "data": …}`, one
/// [`DeliveryFrame::Data`] each, after [`DeliveryFrame::Ready`]. Each event is
/// checked against the subscriber's node permissions and, for a document
/// event, whether the subscriber may observe the document (`visibility`
/// decides); an event the subscriber may not see is skipped. A replicator
/// report keeps its details only when `replicator_details_visible`. `closing`
/// completes the stream at once, also while a visibility check is pending.
pub fn events<V, C>(
    mut subscription: events::Subscription,
    closing: C,
    visibility: V,
) -> impl Stream<Item = DeliveryFrame<Value>>
where
    V: EventVisibility,
    C: Future<Output = ()>,
{
    async_stream::stream! {
        let mut closing = std::pin::pin!(closing);
        yield DeliveryFrame::Ready;
        'deliver: loop {
            let Some(message) = next_unless_closing(closing.as_mut(), subscription.recv()).await else {
                break;
            };
            macro_rules! visible {
                ($check:expr) => {
                    match unless_closing(closing.as_mut(), $check).await {
                        None => break 'deliver,
                        Some(visible) => visible,
                    }
                };
            }
            let event = if let Some(data) = message.as_topic_peer_event() {
                if !visible!(visibility.can_observe_node(NodePermission::P2pPeerInfo)) {
                    continue;
                }
                json!({
                    "name": "topic-peer-event",
                    "data": {
                        "peer_id": data.peer_id,
                        "topic": data.topic,
                        "event_type": data.event_type,
                    }
                })
            } else if let Some(update) = message.as_update() {
                if !visible!(visibility.can_observe_node(NodePermission::DocumentRead)) {
                    continue;
                }
                let subject_doc_id = update.subject_doc_id.as_deref().unwrap_or(&update.doc_id);
                if !visible!(visibility.can_observe(&update.collection_id, subject_doc_id)) {
                    continue;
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
                if !visible!(visibility.can_observe_node(NodePermission::DocumentRead)) {
                    continue;
                }
                let subject_doc_id = data.subject_doc_id.as_deref().unwrap_or(&data.doc_id);
                if !visible!(visibility.can_observe(&data.collection_id, subject_doc_id)) {
                    continue;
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
            } else if let Some(data) = message.as_acp_height_advanced() {
                if !visible!(visibility.can_observe_node(NodePermission::DacStatus)) {
                    continue;
                }
                json!({
                    "name": "acp-height-advanced",
                    "data": {
                        "height": data.height,
                        "module_state_root": data.module_state_root,
                    }
                })
            } else if let Some(data) = message.as_acp_cache_invalidated() {
                if !visible!(visibility.can_observe_node(NodePermission::DacStatus)) {
                    continue;
                }
                json!({
                    "name": "acp-cache-invalidated",
                    "data": {
                        "height": data.height,
                        "module_state_root": data.module_state_root,
                        "previous_root": data.previous_root,
                        "entries_invalidated": data.entries_invalidated,
                    }
                })
            } else if let Some(data) = message.as_acp_takeover_reconciled() {
                if !visible!(visibility.can_observe_node(NodePermission::DacStatus)) {
                    continue;
                }
                takeover_reconciled(data)
            } else if message.name == events::EventName::ReplicatorCompleted {
                let allow_details = visible!(visibility.replicator_details_visible());
                let data = message
                    .as_replicator_completed()
                    .filter(|_| allow_details)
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

fn takeover_reconciled(data: &events::AcpTakeoverReconciledData) -> Value {
    let submission = |item: &events::AcpTakeoverSubmission| {
        json!({
            "kind": item.kind,
            "policy_id": item.policy_id,
            "resource": item.resource,
            "object": item.object,
            "relation": item.relation,
            "subject": item.subject,
            "add": item.add,
            "actor": item.actor,
        })
    };
    json!({
        "name": "acp-takeover-reconciled",
        "data": {
            "term": data.term,
            "cut_height": data.cut_height,
            "cut_block": data.cut_block,
            "closed": data.closed,
            "applied_again": data.applied_again.iter().map(submission).collect::<Vec<_>>(),
            "owed_again": data.owed_again.iter().map(submission).collect::<Vec<_>>(),
            "unrestorable": data.unrestorable.iter().map(|item| json!({
                "kind": item.kind,
                "policy_id": item.policy_id,
                "resource": item.resource,
                "object": item.object,
                "actor": item.actor,
                "reason": item.reason,
            })).collect::<Vec<_>>(),
        }
    })
}
