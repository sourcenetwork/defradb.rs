//! Warnings for retired CLI configuration keys.

use serde_yaml::Value;

/// A removed `acp` key and what the operator does instead.
const REMOVED_ACP_KEYS: &[(&str, &str)] = &[
    ("vera_rs_address", "set acp.vera_address instead"),
    ("hub_rs_address", "set acp.vera_address instead"),
    ("sourcehub_address", GO_CHAIN_REMOVED),
    ("sourcehub_grpc_address", GO_CHAIN_REMOVED),
    ("sourcehub_comet_address", GO_CHAIN_REMOVED),
    ("sourcehub_events_ws", GO_CHAIN_REMOVED),
    ("sourcehub_chain_id", GO_CHAIN_REMOVED),
    ("vera_grpc_address", GO_CHAIN_REMOVED),
    ("vera_comet_address", GO_CHAIN_REMOVED),
    ("vera_events_ws", GO_CHAIN_REMOVED),
    ("vera_chain_id", GO_CHAIN_REMOVED),
    ("circuit_breaker_threshold", GO_CHAIN_REMOVED),
    ("circuit_breaker_reset_timeout", GO_CHAIN_REMOVED),
    ("cache_ttl", GO_CHAIN_REMOVED),
];

const GO_CHAIN_REMOVED: &str =
    "the Go-chain ACP provider was removed; acp.vera_address names a vera.rs node";

const REMOVED_NET_KEYS: &[&str] = &[
    "p2p_addresses",
    "pubsub_enabled",
    "relay_enabled",
    "max_msg_size",
    "max_car_size",
    "stream_timeout",
    "max_p2p_tasks",
    "connection_manager_low_water",
    "connection_manager_high_water",
    "connection_manager_grace_period_ms",
    "max_connections_per_peer",
    "transport",
    "iroh_relay_url",
    "iroh_relay_mode",
    "iroh_relay_urls",
    "iroh_discovery",
    "iroh_discovery_origin_domain",
    "iroh_pkarr_relay_url",
    "iroh_bind_port",
    "iroh_bind_addr",
    "iroh_relay_server",
    "iroh_max_concurrent_multipath_paths",
];

const PINC_REPLACEMENT: &str =
    "libp2p and iroh were removed; configure pinc using net.pinc_* settings";

pub(super) fn apply(root: &mut Value, warnings: &mut Vec<String>) {
    if let Some(Value::Mapping(acp)) = root.get_mut("acp") {
        for (key, instead) in REMOVED_ACP_KEYS {
            if acp.remove(*key).is_some() {
                warnings.push(format!("acp.{key} is ignored: {instead}"));
            }
        }
    }

    if let Some(Value::Mapping(net)) = root.get_mut("net") {
        for key in REMOVED_NET_KEYS {
            if net.remove(*key).is_some() {
                warnings.push(format!("net.{key} is ignored: {PINC_REPLACEMENT}"));
            }
        }

        // Keep restrictions for strict parsing to reject rather than opening access.
        let allowlist = "iroh_allowed_peers";
        if matches!(net.get(allowlist), Some(Value::Sequence(peers)) if peers.is_empty()) {
            net.remove(allowlist);
            warnings.push(format!("net.{allowlist} is ignored: {PINC_REPLACEMENT}"));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::REMOVED_NET_KEYS;

    #[test]
    fn the_table_matches_the_lean_model() {
        let lean = include_str!("../../../../../proofs/lean/LegacyRustNetConfig.lean");
        let table = lean
            .split_once("def retiredKeys : List String := [")
            .and_then(|(_, rest)| rest.split_once(']'))
            .expect("LegacyRustNetConfig.lean defines retiredKeys")
            .0;
        let keys: Vec<_> = table
            .split(',')
            .map(str::trim)
            .map(|key| key.trim_matches('"'))
            .collect();
        assert_eq!(keys, REMOVED_NET_KEYS);
    }
}
