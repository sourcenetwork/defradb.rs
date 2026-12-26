use acp::nac::NodePermission;
use events::EventName;

use super::event_filter;

#[test]
fn event_filter_rejects_unknown_filters() {
    let err = event_filter(Some("typo-event")).unwrap_err();
    assert_eq!(err.to_string(), "unsupported event filter: typo-event");
}

#[test]
fn event_filter_accepts_takeover_reports() {
    let filter = event_filter(Some("acp-takeover-reconciled")).expect("takeover filter");
    assert_eq!(filter.events, vec![EventName::AcpTakeoverReconciled]);
    assert_eq!(filter.permissions, &[NodePermission::DacStatus]);
}

#[test]
fn event_filter_wildcard_requires_all_stream_permissions() {
    let filter = event_filter(None).expect("wildcard filter");
    assert_eq!(filter.events, vec![EventName::WildCard]);
    assert_eq!(
        filter.permissions,
        &[
            NodePermission::DocumentRead,
            NodePermission::P2pPeerInfo,
            NodePermission::DacStatus,
        ]
    );
}
