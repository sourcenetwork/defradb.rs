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
    ("iroh_relay_server", "run defradb hub and set net.pinc_hubs"),
    ("iroh_max_concurrent_multipath_paths", NO_PINC_SETTING),
    ("iroh_network_secret", NO_PINC_SETTING),
    ("iroh_public_collections", NO_PINC_SETTING),
    ("iroh_service_role", NO_PINC_SETTING),
    ("iroh_replicator", NO_PINC_SETTING),
    ("iroh_custom_services", NO_PINC_SETTING),
];

/// A `net` setting the file's legacy migration could not carry over or check.
///
/// `defradb start`'s flags are applied after the file, and a flag for the same
/// setting replaces the file's value, so the failure only applies while the
/// file's value is the effective one. The loader records it here and reports
/// it once the flags have had their say (`defra.cli.config.legacy_rust_net`).
#[derive(Debug, Clone)]
pub struct PendingNetError {
    pub(crate) key: super::NetSetting,
    pub(crate) path: std::path::PathBuf,
    pub(crate) message: String,
}

impl PendingNetError {
    fn new(key: super::NetSetting, path: &std::path::Path, error: serde_yaml::Error) -> Self {
        Self {
            key,
            path: path.to_path_buf(),
            message: error.to_string(),
        }
    }
}

pub(super) fn apply(
    root: &mut Value,
    path: &std::path::Path,
    warnings: &mut Vec<String>,
    pending: &mut Vec<PendingNetError>,
) {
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
        migrate_allowlist(net, path, warnings, pending);
        migrate_bind::<std::net::IpAddr>(
            net,
            "iroh_bind_addr",
            "pinc_bind_addr",
            super::NetSetting::BindAddr,
            path,
            warnings,
            pending,
        );
        migrate_bind::<u16>(
            net,
            "iroh_bind_port",
            "pinc_bind_port",
            super::NetSetting::BindPort,
            path,
            warnings,
            pending,
        );
    }
}

/// Carry the legacy allowlist forward and check the effective current list.
///
/// The current list is checked whether or not a legacy list is present,
/// because an empty legacy list leaves it in force. The check happens on the
/// value the flags leave: a `--pinc-allowed-peers` flag replaces the file's
/// list, so its failure does not fail the start.
fn migrate_allowlist(
    net: &mut Mapping,
    path: &std::path::Path,
    warnings: &mut Vec<String>,
    pending: &mut Vec<PendingNetError>,
) {
    const OLD: &str = "iroh_allowed_peers";
    const NEW: &str = "pinc_allowed_peers";

    let migration = |reason: &str| migration_error(OLD, NEW, reason, "the intended pinc peer IDs");
    let current = |reason: &str| {
        <serde_yaml::Error as serde::de::Error>::custom(format!("invalid net.{NEW}: {reason}"))
    };
    let legacy = net.remove(OLD);
    // A value that cannot be read is taken out of the map, so the strict
    // parser does not report it first in its own words, and the failure is
    // recorded for the flags to answer for.
    let (current_peers, unreadable) = match net.get(NEW) {
        None => (None, false),
        Some(value) => match parse_peer_ids(value, current) {
            Ok(peers) => (Some(peers), false),
            Err(error) => {
                net.remove(NEW);
                pending.push(PendingNetError::new(
                    super::NetSetting::Allowlist,
                    path,
                    error,
                ));
                (None, true)
            }
        },
    };
    let Some(legacy) = legacy else {
        return;
    };
    // A current list that cannot be read can be neither compared nor kept, so
    // its failure is the one to report.
    if unreadable {
        return;
    }
    match legacy.as_sequence() {
        Some(peers) if peers.is_empty() => {
            warnings.push(format!(
                "net.{OLD} is empty and ignored; net.{NEW} is unchanged"
            ));
            return;
        }
        Some(_) => {}
        None => {
            pending.push(PendingNetError::new(
                super::NetSetting::Allowlist,
                path,
                migration("expected a list"),
            ));
            return;
        }
    }
    let legacy_peers = match parse_peer_ids(&legacy, migration) {
        Ok(peers) => peers,
        Err(error) => {
            pending.push(PendingNetError::new(
                super::NetSetting::Allowlist,
                path,
                error,
            ));
            return;
        }
    };
    match current_peers {
        Some(current_peers) if current_peers == legacy_peers => {
            warnings.push(equal_warning(OLD, NEW))
        }
        Some(_) => pending.push(PendingNetError::new(
            super::NetSetting::Allowlist,
            path,
            migration("the lists differ"),
        )),
        None => {
            net.insert(NEW.into(), legacy);
            warnings.push(migrated_warning(OLD, NEW));
        }
    }
}

type PeerIdError = fn(&str) -> serde_yaml::Error;

fn parse_peer_ids(value: &Value, error: PeerIdError) -> Result<Vec<String>, serde_yaml::Error> {
    let peers = value
        .as_sequence()
        .ok_or_else(|| error("expected a list"))?;
    let mut parsed = Vec::with_capacity(peers.len());
    for (index, peer) in peers.iter().enumerate() {
        let position = index + 1;
        let id = peer
            .as_str()
            .ok_or_else(|| error(&format!("entry {position} must be a string")))?;
        parsed.push(
            defra_pinc::parse_canonical_peer_id(id)
                .map_err(|err| error(&format!("entry {position} ({id:?}): {err}")))?
                .to_string(),
        );
    }
    parsed.sort_unstable();
    parsed.dedup();
    Ok(parsed)
}

/// Carry a legacy bind forward and check the effective current one.
///
/// As with the allowlist, a malformed or conflicting current value waits for
/// `defradb start`'s flags, which replace the file's value: a
/// `--pinc-bind-addr` or `--pinc-bind-port` flag fails the start for its own
/// value instead.
fn migrate_bind<T>(
    net: &mut Mapping,
    old: &str,
    new: &str,
    key: super::NetSetting,
    path: &std::path::Path,
    warnings: &mut Vec<String>,
    pending: &mut Vec<PendingNetError>,
) where
    T: serde::de::DeserializeOwned + PartialEq,
{
    let parse = |key: &str, raw: &Value| {
        Option::<T>::deserialize(raw).map_err(|err| {
            <serde_yaml::Error as serde::de::Error>::custom(format!("invalid net.{key}: {err}"))
        })
    };
    let legacy = net.remove(old);
    // The outer option says whether the key is there at all: a key set to
    // null is an explicit value that conflicts with a non-null legacy bind,
    // while an absent key takes it.
    let (current, unreadable): (Option<Option<T>>, bool) = match net.get(new) {
        None => (None, false),
        Some(raw) => match parse(new, raw) {
            Ok(current) => (Some(current), false),
            Err(error) => {
                net.remove(new);
                pending.push(PendingNetError::new(key, path, error));
                (None, true)
            }
        },
    };
    let Some(legacy) = legacy else {
        return;
    };
    // A current value that cannot be read is the failure to report; migrating
    // over it would hide the reason.
    if unreadable {
        return;
    }
    let value = match parse(old, &legacy) {
        Ok(value) => value,
        Err(error) => {
            pending.push(PendingNetError::new(key, path, error));
            return;
        }
    };
    let Some(value) = value else {
        warnings.push(format!(
            "net.{old} is null and ignored; net.{new} is unchanged"
        ));
        return;
    };
    match current {
        Some(current) if current == Some(value) => warnings.push(equal_warning(old, new)),
        Some(_) => pending.push(PendingNetError::new(
            key,
            path,
            migration_error(
                old,
                new,
                &format!("conflicts with net.{new}"),
                "the intended bind value",
            ),
        )),
        None => {
            net.insert(new.into(), legacy);
            warnings.push(migrated_warning(old, new));
        }
    }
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
    use std::path::Path;

    use super::REMOVED_NET_KEYS;
    use crate::config::{Config, NetSetting};

    #[test]
    fn the_table_matches_the_lean_model() {
        let lean = include_str!("../../../../../proofs/lean/LegacyRustNetConfig.lean");
        let table = lean
            .split_once("def retiredKeys : List String := [")
            .and_then(|(_, rest)| rest.split_once(']'))
            .expect("LegacyRustNetConfig.lean defines retiredKeys")
            .0;
        let keys = table
            .split(',')
            .map(|key| key.trim().trim_matches('"'))
            .collect::<Vec<_>>();
        let table = REMOVED_NET_KEYS
            .iter()
            .map(|(key, _)| *key)
            .collect::<Vec<_>>();
        assert_eq!(keys, table);
    }

    #[test]
    fn the_models_migrated_keys_leave_the_strict_parser() {
        let lean = include_str!("../../../../../proofs/lean/LegacyRustNetConfig.lean");
        let keys = lean
            .split_once("def migratedKeys : List String :=")
            .and_then(|(_, rest)| rest.split_once('['))
            .and_then(|(_, rest)| rest.split_once(']'))
            .expect("LegacyRustNetConfig.lean defines migratedKeys")
            .0
            .split(',')
            .map(|key| key.trim().trim_matches('"'))
            .collect::<Vec<_>>();
        assert_eq!(
            keys,
            ["iroh_allowed_peers", "iroh_bind_addr", "iroh_bind_port"]
        );
        let mut root = serde_yaml::from_str(
            "net:\n  iroh_allowed_peers: []\n  iroh_bind_addr: null\n  iroh_bind_port: null\n",
        )
        .unwrap();
        super::apply(
            &mut root,
            Path::new("config.yaml"),
            &mut Vec::new(),
            &mut Vec::new(),
        );
        let net = root.get("net").unwrap();
        for key in keys {
            assert!(net.get(key).is_none(), "{key} reached strict parsing");
        }
    }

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
    fn malformed_current_allowlists_fail_even_for_an_empty_legacy_list() {
        let rootdir = tempfile::tempdir().unwrap();
        let config_path = rootdir.path().join("config.yaml");
        for (current, reason) in [
            ("null", "expected a list"),
            ("[42]", "entry 1 must be a string"),
            (
                "[abc]",
                "entry 1 (\"abc\"): invalid peer ID: invalid pinc peer ID:",
            ),
        ] {
            fs::write(
                &config_path,
                format!("net:\n  iroh_allowed_peers: []\n  pinc_allowed_peers: {current}\n"),
            )
            .unwrap();
            let error = Config::load_from_file(&config_path)
                .unwrap()
                .validate()
                .unwrap_err()
                .to_string();
            assert!(error.contains("invalid net.pinc_allowed_peers:"), "{error}");
            assert!(error.contains(reason), "{error}");
        }
    }

    #[test]
    fn malformed_current_binds_are_checked_even_with_null_legacy() {
        let rootdir = tempfile::tempdir().unwrap();
        let path = rootdir.path().join("config.yaml");
        for (key, setting, value) in [
            ("addr", NetSetting::BindAddr, "not-an-ip"),
            ("port", NetSetting::BindPort, "not-a-port"),
        ] {
            fs::write(
                &path,
                format!("net:\n  iroh_bind_{key}: null\n  pinc_bind_{key}: {value}\n"),
            )
            .unwrap();
            let mut config = Config::load_from_file(&path).unwrap();
            let error = config.validate().unwrap_err().to_string();
            assert!(
                error.contains(&format!("invalid net.pinc_bind_{key}:")),
                "{error}"
            );
            // A flag for the setting is the effective value, so the file's
            // failure no longer stops the start.
            config.net_setting_replaced(setting);
            assert!(config.validate().is_ok());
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
