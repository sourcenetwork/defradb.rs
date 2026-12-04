//! Compatibility for settings removed from older Rust config files.

use serde::Deserialize;
use serde_yaml::{Mapping, Value};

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

const NO_PINC_SETTING: &str = "pinc has no equivalent setting";
const HUBS_INSTEAD: &str = "set net.pinc_hubs to use a pinc hub";

const REMOVED_NET_KEYS: &[(&str, &str)] = &[
    (
        "p2p_addresses",
        "set net.pinc_bind_addr and net.pinc_bind_port instead",
    ),
    ("pubsub_enabled", HUBS_INSTEAD),
    ("relay_enabled", HUBS_INSTEAD),
    ("max_msg_size", NO_PINC_SETTING),
    ("max_car_size", NO_PINC_SETTING),
    ("stream_timeout", NO_PINC_SETTING),
    ("max_p2p_tasks", NO_PINC_SETTING),
    ("connection_manager_low_water", NO_PINC_SETTING),
    ("connection_manager_high_water", NO_PINC_SETTING),
    ("connection_manager_grace_period_ms", NO_PINC_SETTING),
    ("max_connections_per_peer", NO_PINC_SETTING),
    ("resource_memory_mib", NO_PINC_SETTING),
    ("resource_file_descriptors", NO_PINC_SETTING),
    ("max_streams_per_peer", NO_PINC_SETTING),
    ("transport", "pinc is the only transport"),
    ("iroh_relay_url", HUBS_INSTEAD),
    ("iroh_relay_mode", HUBS_INSTEAD),
    ("iroh_relay_urls", HUBS_INSTEAD),
    ("iroh_discovery", NO_PINC_SETTING),
    ("iroh_discovery_origin_domain", NO_PINC_SETTING),
    ("iroh_pkarr_relay_url", NO_PINC_SETTING),
    (
        "iroh_relay_server",
        "run defradb p2p hub and set net.pinc_hubs",
    ),
    ("iroh_max_concurrent_multipath_paths", NO_PINC_SETTING),
    ("iroh_network_secret", NO_PINC_SETTING),
    ("iroh_public_collections", NO_PINC_SETTING),
    ("iroh_service_role", NO_PINC_SETTING),
    ("iroh_replicator", NO_PINC_SETTING),
    ("iroh_custom_services", NO_PINC_SETTING),
];

pub(super) fn apply(root: &mut Value, warnings: &mut Vec<String>) -> Result<(), serde_yaml::Error> {
    if let Some(Value::Mapping(acp)) = root.get_mut("acp") {
        for (key, instead) in REMOVED_ACP_KEYS {
            if acp.remove(*key).is_some() {
                warnings.push(format!("acp.{key} is ignored: {instead}"));
            }
        }
    }
    if let Some(Value::Mapping(net)) = root.get_mut("net") {
        for (key, instead) in REMOVED_NET_KEYS {
            if net.remove(*key).is_some() {
                warnings.push(format!("net.{key} is ignored: {instead}"));
            }
        }
        if let Some(legacy) = net.remove("iroh_allowed_peers") {
            warnings.push(migrate_allowlist(net, legacy)?);
        }
        migrate_bind::<std::net::IpAddr>(net, "iroh_bind_addr", "pinc_bind_addr", warnings)?;
        migrate_bind::<u16>(net, "iroh_bind_port", "pinc_bind_port", warnings)?;
    }
    Ok(())
}

fn migrate_allowlist(net: &mut Mapping, legacy: Value) -> Result<String, serde_yaml::Error> {
    const OLD: &str = "iroh_allowed_peers";
    const NEW: &str = "pinc_allowed_peers";
    let error = |reason: &str| migration_error(OLD, NEW, reason, "the intended pinc peer IDs");
    let peers = legacy
        .as_sequence()
        .ok_or_else(|| error("expected a list"))?;
    if peers.is_empty() {
        return Ok(format!(
            "net.{OLD} is empty and ignored; net.{NEW} is unchanged"
        ));
    }
    let mut legacy_peers = Vec::with_capacity(peers.len());
    for (index, peer) in peers.iter().enumerate() {
        let position = index + 1;
        let id = peer
            .as_str()
            .ok_or_else(|| error(&format!("entry {position} must be a string")))?;
        legacy_peers.push(
            defra_pinc::parse_canonical_peer_id(id)
                .map_err(|err| error(&format!("entry {position} ({id:?}): {err}")))?
                .to_string(),
        );
    }
    legacy_peers.sort_unstable();
    legacy_peers.dedup();
    match net.get(NEW) {
        Some(current) => {
            let peers = current
                .as_sequence()
                .ok_or_else(|| error(&format!("net.{NEW} expected a list")))?;
            let mut current_peers = Vec::with_capacity(peers.len());
            for (index, peer) in peers.iter().enumerate() {
                let position = index + 1;
                let id = peer.as_str().ok_or_else(|| {
                    error(&format!("net.{NEW} entry {position} must be a string"))
                })?;
                current_peers.push(
                    defra_pinc::parse_canonical_peer_id(id)
                        .map_err(|err| {
                            error(&format!("net.{NEW} entry {position} ({id:?}): {err}"))
                        })?
                        .to_string(),
                );
            }
            current_peers.sort_unstable();
            current_peers.dedup();
            if current_peers != legacy_peers {
                return Err(error("the lists name different pinc peers"));
            }
            Ok(equal_warning(OLD, NEW))
        }
        None => {
            net.insert(NEW.into(), legacy);
            Ok(migrated_warning(OLD, NEW))
        }
    }
}

fn migrate_bind<T>(
    net: &mut Mapping,
    old: &str,
    new: &str,
    warnings: &mut Vec<String>,
) -> Result<(), serde_yaml::Error>
where
    T: serde::de::DeserializeOwned + PartialEq,
{
    let Some(legacy) = net.remove(old) else {
        return Ok(());
    };
    let parse = |key: &str, raw: &Value| {
        Option::<T>::deserialize(raw).map_err(|err| {
            <serde_yaml::Error as serde::de::Error>::custom(format!("invalid net.{key}: {err}"))
        })
    };
    let Some(value) = parse(old, &legacy)? else {
        warnings.push(format!(
            "net.{old} is null and ignored; net.{new} is unchanged"
        ));
        return Ok(());
    };
    if let Some(current) = net.get(new) {
        if parse(new, current)? != Some(value) {
            return Err(migration_error(
                old,
                new,
                &format!("conflicts with net.{new}"),
                "the intended bind value",
            ));
        }
        warnings.push(equal_warning(old, new));
    } else {
        net.insert(new.into(), legacy);
        warnings.push(migrated_warning(old, new));
    }
    Ok(())
}

fn migration_error(old: &str, new: &str, reason: &str, intended: &str) -> serde_yaml::Error {
    <serde_yaml::Error as serde::de::Error>::custom(format!(
        "cannot migrate net.{old}: {reason}; set net.{new} to {intended} and remove net.{old}"
    ))
}

fn equal_warning(old: &str, new: &str) -> String {
    format!("net.{old} matches net.{new} and is ignored; remove net.{old}")
}

fn migrated_warning(old: &str, new: &str) -> String {
    format!("net.{old} migrated to net.{new}; move the setting there and remove net.{old}")
}

#[cfg(test)]
mod tests {
    use std::fs;

    use crate::config::Config;

    #[test]
    fn a_legacy_allowlist_survives_config_load() {
        let rootdir = tempfile::tempdir().unwrap();
        let config_path = rootdir.path().join("config.yaml");
        let peer = "d75a980182b10ab7d54bfed3c964073a0ee172f3daa62325af021a68f707511a";
        let other = "d75a980182b10ab7d54bfed3c964073a0ee172f3daa62325af021a68f707511b";

        for (lists, outcome, expected) in [
            (
                format!("  iroh_allowed_peers: ['{peer}']\n"),
                "migrated to",
                vec![peer],
            ),
            (
                format!(
                    "  iroh_allowed_peers: ['{peer}', '{peer}', '{other}']\n  pinc_allowed_peers: ['{}', '{}']\n",
                    other.to_uppercase(),
                    peer
                ),
                "matches",
                vec![peer, other],
            ),
            (
                format!("  iroh_allowed_peers: []\n  pinc_allowed_peers: ['{peer}']\n"),
                "is empty and ignored",
                vec![peer],
            ),
        ] {
            fs::write(
                &config_path,
                format!("net:\n  transport: pinc\n  p2p_addresses: []\n{lists}"),
            )
            .unwrap();

            let config = Config::load_from_file(&config_path).unwrap();
            let mut actual = config
                .net
                .pinc_allowed_peers
                .iter()
                .map(|peer| {
                    defra_pinc::parse_canonical_peer_id(peer)
                        .unwrap()
                        .to_string()
                })
                .collect::<Vec<_>>();
            actual.sort_unstable();
            let mut expected = expected
                .into_iter()
                .map(|peer| {
                    defra_pinc::parse_canonical_peer_id(peer)
                        .unwrap()
                        .to_string()
                })
                .collect::<Vec<_>>();
            expected.sort_unstable();
            assert_eq!(actual, expected);
            assert_eq!(config.ignored_keys.len(), 3);
            assert!(config.ignored_keys.iter().any(|warning| {
                warning.contains("net.iroh_allowed_peers")
                    && warning.contains("net.pinc_allowed_peers")
                    && warning.contains(outcome)
            }));
            assert!(config.ignored_keys.iter().any(|warning| {
                warning.contains("net.p2p_addresses")
                    && warning.contains("net.pinc_bind_addr")
                    && warning.contains("net.pinc_bind_port")
            }));
        }
    }

    #[test]
    fn legacy_bind_values_keep_their_typed_meaning() {
        let rootdir = tempfile::tempdir().unwrap();
        let config_path = rootdir.path().join("config.yaml");
        for (settings, outcome) in [
            ("iroh_bind_addr: '::1'\n  iroh_bind_port: 9171", "migrated to"),
            (
                "iroh_bind_addr: '0:0:0:0:0:0:0:1'\n  pinc_bind_addr: '::1'\n  iroh_bind_port: 9171\n  pinc_bind_port: 9171",
                "matches",
            ),
            (
                "iroh_bind_addr: null\n  pinc_bind_addr: '::1'\n  iroh_bind_port: null\n  pinc_bind_port: 9171",
                "is null and ignored",
            ),
        ] {
            fs::write(&config_path, format!("net:\n  {settings}\n")).unwrap();
            let config = Config::load_from_file(&config_path).unwrap();
            assert_eq!(config.net.pinc_bind(), "[::1]:9171".parse().unwrap());
            assert_eq!(config.ignored_keys.len(), 2);
            assert!(config.ignored_keys.iter().all(|warning| warning.contains(outcome)));
        }
    }
}
