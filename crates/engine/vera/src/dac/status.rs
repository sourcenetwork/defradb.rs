//! The provider's status as the node reports it (`GET /api/v0/acp/status`).

use crate::provider::AcpLightClientStatus;

/// `status`, with the delegation audience the provider names.
pub(super) fn node_status(
    status: AcpLightClientStatus,
    delegation: Option<acp::DelegationAudience>,
) -> acp::LightClientStatus {
    acp::LightClientStatus {
        height: status.height,
        chain_time: status.chain_time,
        module_state_root: status.module_state_root,
        cache_entries: status.cache_entries,
        last_invalidation_height: status.last_invalidation_height,
        connected: status.connected,
        delegation,
        owed_replays: status.owed_replays,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    #[mantra_macros::req_test("defra.acp.vera_backup_owed_replays")]
    fn the_node_reports_how_many_requests_wait_on_a_backup() {
        let status = node_status(
            AcpLightClientStatus {
                height: 9,
                chain_time: Some(1_000),
                module_state_root: "0xroot".into(),
                cache_entries: 3,
                owner_cache_entries: 0,
                owner_cache_bytes: 0,
                owner_cache_hits: 0,
                owner_cache_misses: 0,
                last_invalidation_height: 4,
                connected: true,
                owed_replays: 2,
            },
            None,
        );
        assert_eq!(status.owed_replays, 2);
        assert_eq!(
            (status.height, status.chain_time, status.cache_entries),
            (9, Some(1_000), 3)
        );
        assert_eq!(
            serde_json::to_value(&status).unwrap()["owed_replays"],
            2,
            "GET /api/v0/acp/status carries it"
        );
    }
}
