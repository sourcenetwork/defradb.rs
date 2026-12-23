//! The event filter an event stream subscribes with.

use acp::nac::NodePermission;
use events::EventName;

/// The event names a stream subscribes to and the node permissions opening it
/// needs.
#[derive(Debug)]
pub struct EventFilter {
    pub permissions: &'static [NodePermission],
    pub events: Vec<EventName>,
}

/// An event filter name the stream does not serve.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("unsupported event filter: {0}")]
pub struct UnsupportedEvent(pub String);

const WILDCARD_EVENT_PERMISSIONS: &[NodePermission] = &[
    NodePermission::DocumentRead,
    NodePermission::P2pPeerInfo,
    NodePermission::DacStatus,
];

/// Parse the `event` query parameter into the events to subscribe to and the
/// permissions opening the stream needs.
#[cfg_attr(
    all(dylint_lib = "defra_code_shape", not(test)),
    expect(
        crate_result,
        reason = "a name the stream does not serve, which a surface answers as a bad request of its own"
    )
)]
pub fn event_filter(event: Option<&str>) -> Result<EventFilter, UnsupportedEvent> {
    match event {
        None => Ok(EventFilter {
            permissions: WILDCARD_EVENT_PERMISSIONS,
            events: vec![EventName::WildCard],
        }),
        Some("topic-peer-event") => Ok(EventFilter {
            permissions: &[NodePermission::P2pPeerInfo],
            events: vec![EventName::TopicPeerEvent],
        }),
        Some("acp-cache-invalidated") => Ok(EventFilter {
            permissions: &[NodePermission::DacStatus],
            events: vec![EventName::AcpCacheInvalidated],
        }),
        Some("acp-height-advanced") => Ok(EventFilter {
            permissions: &[NodePermission::DacStatus],
            events: vec![EventName::AcpHeightAdvanced],
        }),
        Some("acp-takeover-reconciled") => Ok(EventFilter {
            permissions: &[NodePermission::DacStatus],
            events: vec![EventName::AcpTakeoverReconciled],
        }),
        Some("update") => Ok(EventFilter {
            permissions: &[NodePermission::DocumentRead],
            events: vec![EventName::Update],
        }),
        Some("merge-complete") => Ok(EventFilter {
            permissions: &[NodePermission::DocumentRead],
            events: vec![EventName::MergeComplete],
        }),
        Some(other) => Err(UnsupportedEvent(other.to_owned())),
    }
}

#[cfg(test)]
#[path = "../../../tests/stream/delivery_event_filter.rs"]
mod tests;
