//! Nodes started from config files written by Go or older Rust binaries.

use integration_test::actions::{
    ActivePeers, AddCollection, AllowStreamPeer, ConnectPeers, GetCollections, NewNode, PeerInfo,
    PushCommit, Request, SyncCounters,
};
use integration_test::m;
use integration_test::nodes::ProcessBinary;
use integration_test::scenario::{captures, Common, Eventually, Text, DEFAULT_NODE};
use integration_test::test_case::TestCase;
use integration_test::ClientType;
use serde_json::json;

/// The `config.yaml` Go DefraDB's `start --no-keyring` writes into a new
/// rootdir, with `{p2paddress}` and `{p2pdisabled}` left to fill.
const GO_CONFIG: &str = r#""": ./root
acp:
    document:
        remote:
            address: ""
        type: local
api:
    address: 127.0.0.1:9181
    allowed-origins: []
    audience: ""
    privkeypath: ""
    pubkeypath: ""
datastore:
    badger:
        valuelogfilesize: 1073741824
    defaultkeytype: secp256k1
    maxtxnretries: 5
    noencryption: false
    nosearchableencryption: false
    nosigning: false
    path: data
    store: badger
development: false
keyring:
    backend: file
    disabled: true
    namespace: defradb
    path: keys
log:
    caller: false
    colordisabled: false
    format: text
    level: info
    output: stderr
    overrides: ""
    source: false
    stacktrace: false
net:
    p2paddresses:
        - {p2paddress}
    p2pblocksynctimeout: 30
    p2pdisabled: {p2pdisabled}
    peers: []
    pubsubenabled: true
    relay: false
replicator:
    retryintervals:
        - 30
        - 60
        - 120
        - 240
        - 480
        - 960
        - 1920
secretfile: .env
telemetry:
    disabled: false
"#;

fn go_config(p2paddress: &str, p2pdisabled: bool) -> String {
    GO_CONFIG
        .replace("{p2paddress}", p2paddress)
        .replace("{p2pdisabled}", &p2pdisabled.to_string())
}

/// A request that needs no collection, so the node's GraphQL endpoint is
/// shown to serve whatever the config's `development` says.
fn introspection() -> Request {
    Request {
        request: "query { __schema { queryType { name } } }".into(),
        expected_data: json!({ "__schema": { "queryType": { "name": "Query" } } }),
        ..Default::default()
    }
}

/// Go's `p2paddresses` are libp2p addresses, which a pinc node has no use
/// for: the node still runs P2P, on its own pinc address, which a config
/// naming no `net.pinc_bind_addr` binds on loopback.
#[test]
#[mantra_macros::req_test("defra.cli.config.go_layout")]
#[mantra_macros::req_test("defra.cli.pinc")]
fn a_go_config_runs_p2p_on_pinc() {
    TestCase {
        id: integration_test::scenario_id!(),
        actions: vec![
            NewNode {
                go_config: Some(go_config("/ip4/127.0.0.1/tcp/9171", false)),
                ..Default::default()
            }
            .into(),
            PeerInfo {
                expected_data: json!({
                    "addresses": [m::substring("@127.0.0.1:")],
                }),
                ..Default::default()
            }
            .into(),
            introspection().into(),
        ],
        ..Default::default()
    }
    .execute();
}

/// Go's block-sync timeout is a real CLI setting now, so a value above the
/// old fixed 35-second watchdog starts the same pinc node without special
/// handling.
#[test]
#[mantra_macros::req_test("defra.cli.config.go_layout")]
#[mantra_macros::req_test("defra.cli.pinc.block_sync_timeout")]
fn a_go_config_carries_a_long_block_sync_timeout() {
    let config = go_config("/ip4/127.0.0.1/tcp/9171", false)
        .replace("p2pblocksynctimeout: 30", "p2pblocksynctimeout: 40");
    TestCase {
        id: integration_test::scenario_id!(),
        actions: vec![
            NewNode {
                go_config: Some(config),
                ..Default::default()
            }
            .into(),
            PeerInfo {
                expected_data: json!({
                    "addresses": [m::substring("@127.0.0.1:")],
                }),
                ..Default::default()
            }
            .into(),
            SyncCounters {
                at_most: std::collections::BTreeMap::from([(
                    "block_sync_timeout_secs".to_string(),
                    40,
                )]),
                at_least: std::collections::BTreeMap::from([(
                    "block_sync_timeout_secs".to_string(),
                    40,
                )]),
                ..Default::default()
            }
            .into(),
        ],
        ..Default::default()
    }
    .execute();
}

/// A real pinc provider answers 36 seconds after the fetch starts. The node's
/// 40-second setting must let that answer complete, where the old 35-second
/// coordinator watchdog would have abandoned it.
#[test]
#[mantra_macros::req_test("defra.cli.config.go_layout")]
#[mantra_macros::req_test("defra.cli.pinc.block_sync_timeout")]
fn a_go_config_waits_for_a_pinc_answer_after_36_seconds_when_set_to_40() {
    let config = go_config("/ip4/127.0.0.1/tcp/9171", false)
        .replace("p2pblocksynctimeout: 30", "p2pblocksynctimeout: 40");
    TestCase {
        id: integration_test::scenario_id!(),
        actions: vec![
            NewNode {
                go_config: Some(config),
                ..Default::default()
            }
            .into(),
            AddCollection {
                sdl: "type Users { name: String }".into(),
                ..Default::default()
            }
            .into(),
            GetCollections {
                collection_name: Some("Users".into()),
                filtered: true,
                common: Common {
                    capture: captures([
                        ("collection", "/collections/0/CollectionID"),
                        ("version", "/collections/0/VersionID"),
                    ]),
                    ..Default::default()
                },
                ..Default::default()
            }
            .into(),
            PushCommit {
                target: "db".into(),
                collection_id: Text::reference("collection"),
                version_id: Text::reference("version"),
                fields: json!({ "name": "Slow" })
                    .as_object()
                    .expect("the fields are an object")
                    .clone(),
                block_sync_delay_ms: Some(36_000),
                ..Default::default()
            }
            .into(),
            Request {
                request: "query { Users { name } }".into(),
                expected_data: json!({ "Users": [{ "name": "Slow" }] }),
                common: Common {
                    eventually: Some(Eventually {
                        timeout_millis: Some(55_000),
                        interval_millis: Some(250),
                    }),
                    ..Default::default()
                },
                ..Default::default()
            }
            .into(),
        ],
        client_types: Some(&[ClientType::InProcess]),
        ..Default::default()
    }
    .execute();
}

/// Go treats zero as "use the default", and so does the Rust loader.
#[test]
#[mantra_macros::req_test("defra.cli.config.go_layout")]
#[mantra_macros::req_test("defra.cli.pinc.block_sync_timeout")]
fn a_go_config_reads_a_zero_block_sync_timeout_as_the_default() {
    let config = go_config("/ip4/127.0.0.1/tcp/9171", false)
        .replace("p2pblocksynctimeout: 30", "p2pblocksynctimeout: 0");
    TestCase {
        id: integration_test::scenario_id!(),
        actions: vec![
            NewNode {
                go_config: Some(config),
                ..Default::default()
            }
            .into(),
            SyncCounters {
                at_most: std::collections::BTreeMap::from([(
                    "block_sync_timeout_secs".to_string(),
                    30,
                )]),
                at_least: std::collections::BTreeMap::from([(
                    "block_sync_timeout_secs".to_string(),
                    30,
                )]),
                ..Default::default()
            }
            .into(),
        ],
        ..Default::default()
    }
    .execute();
}

#[test]
#[mantra_macros::req_test("defra.cli.pinc.block_sync_timeout")]
fn a_zero_block_sync_timeout_flag_uses_the_default() {
    TestCase {
        id: integration_test::scenario_id!(),
        actions: vec![
            NewNode {
                start_args: vec![Text::from("--p2p-block-sync-timeout"), Text::from("0")],
                ..Default::default()
            }
            .into(),
            SyncCounters {
                at_most: std::collections::BTreeMap::from([(
                    "block_sync_timeout_secs".to_string(),
                    30,
                )]),
                at_least: std::collections::BTreeMap::from([(
                    "block_sync_timeout_secs".to_string(),
                    30,
                )]),
                ..Default::default()
            }
            .into(),
        ],
        ..Default::default()
    }
    .execute();
}

/// A non-default start flag reaches the node's pinc configuration rather than
/// leaving the endpoint at its default.
#[test]
#[mantra_macros::req_test("defra.cli.pinc.block_sync_timeout")]
fn a_block_sync_timeout_flag_reaches_the_node() {
    TestCase {
        id: integration_test::scenario_id!(),
        actions: vec![
            NewNode {
                start_args: vec![Text::from("--p2p-block-sync-timeout"), Text::from("40")],
                ..Default::default()
            }
            .into(),
            SyncCounters {
                at_most: std::collections::BTreeMap::from([(
                    "block_sync_timeout_secs".to_string(),
                    40,
                )]),
                at_least: std::collections::BTreeMap::from([(
                    "block_sync_timeout_secs".to_string(),
                    40,
                )]),
                ..Default::default()
            }
            .into(),
        ],
        ..Default::default()
    }
    .execute();
}

/// `net.pinc_public_addrs` are listed ahead of the addresses the node binds.
#[test]
#[mantra_macros::req_test("defra.cli.pinc.public_addrs")]
fn a_configured_public_address_is_listed_first() {
    let config = go_config("/ip4/127.0.0.1/tcp/9171", false).replace(
        "    relay: false\n",
        "    relay: false\n    pinc_public_addrs:\n        - 203.0.113.7:9171\n",
    );
    TestCase {
        id: integration_test::scenario_id!(),
        actions: vec![
            NewNode {
                go_config: Some(config),
                ..Default::default()
            }
            .into(),
            PeerInfo {
                expected_data: json!({
                    "addresses": [
                        m::substring("@203.0.113.7:9171"),
                        m::substring("@127.0.0.1:"),
                    ],
                }),
                ..Default::default()
            }
            .into(),
        ],
        ..Default::default()
    }
    .execute();
}

#[test]
#[mantra_macros::req_test("defra.cli.config.go_layout")]
fn a_go_config_disables_p2p() {
    TestCase {
        id: integration_test::scenario_id!(),
        actions: vec![
            NewNode {
                go_config: Some(go_config("/ip4/127.0.0.1/tcp/0", true)),
                ..Default::default()
            }
            .into(),
            PeerInfo {
                expected_data: json!({ "addresses": [] }),
                ..Default::default()
            }
            .into(),
            introspection().into(),
        ],
        ..Default::default()
    }
    .execute();
}

// Config::default() as serialized before #3415 with the default build features.
const LEGACY_RUST_CONFIG: &str = r#"
log:
  level: info
  output: stderr
  format: text
  stacktrace: false
  source: false
  color_disabled: false
  overrides: ''
api:
  address: 127.0.0.1:9181
  allowed_origins: []
  pubkey_path: ''
  privkey_path: ''
  max_body_size: 0
  max_schema_size: 0
  max_backup_size: 104857600
  request_timeout: 300
  commit_timeout_ms: 0
  max_concurrent_requests: 1000
  query_timeout: 30
  transaction_idle_timeout: 600
  transaction_cleanup_interval: 60
  query_max_depth: 20
  query_max_width: 100
  query_max_filter_depth: 50
  query_max_fragment_nesting: 32
  introspection_cache: true
embedding:
  url: ''
  model: ''
  api_key_env: OPENAI_API_KEY
datastore:
  store: regolith
  path: data
  max_txn_retries: 5
  no_encryption: false
  no_searchable_encryption: false
  no_signing: false
  default_key_type: secp256k1
  durability: immediate
  max_merge_depth: 8192
  at_rest_encryption: false
net:
  p2p_disabled: false
  p2p_addresses:
  - /ip4/127.0.0.1/tcp/9171
  peers: []
  pubsub_enabled: true
  relay_enabled: true
  max_msg_size: 16777216
  max_car_size: 67108864
  stream_timeout: 30
  max_p2p_tasks: 64
  connection_manager_low_water: 100
  connection_manager_high_water: 400
  connection_manager_grace_period_ms: 20000
  max_connections_per_peer: 4
  resource_memory_mib: null
  resource_file_descriptors: null
  max_streams_per_peer: null
  transport: libp2p
  iroh_relay_url: null
  iroh_relay_mode: null
  iroh_relay_urls: []
  iroh_discovery: true
  iroh_discovery_origin_domain: null
  iroh_pkarr_relay_url: null
  iroh_bind_port: null
  iroh_bind_addr: null
  iroh_allowed_peers: []
  pinc_hubs: []
  iroh_relay_server: null
  iroh_max_concurrent_multipath_paths: null
  iroh_network_secret: null
  iroh_public_collections: []
  iroh_service_role: null
  iroh_replicator: false
  iroh_custom_services: []
  p2p_rate_limit_burst: 500
  p2p_rate_limit_rate: 50.0
  p2p_max_doc_sync_request_doc_ids: 1000
  p2p_max_pending_dags: 1000
  p2p_max_concurrent_dag_fetches: 4
  p2p_pending_dag_ttl_secs: 300
  p2p_rebroadcast_on_merge: false
  p2p_push_queue_capacity: 1024
  p2p_push_queue_byte_capacity: 33554432
  p2p_max_active_pushes_per_peer: 4
keyring:
  backend: file
  path: keys
  namespace: defradb
  disabled: false
acp:
  node_enable: false
  document_type: none
  remote_address: ''
  request_timeout: 5
  receipt_timeout: 30
development: false
secret_file: .env
telemetry_disabled: false
replicator_retry_intervals:
- 30
- 60
- 120
- 240
- 480
- 960
- 1920
workers: {}
"#;

#[test]
#[mantra_macros::req_test("defra.cli.config.legacy_rust_net")]
fn a_legacy_rust_config_starts() {
    TestCase {
        id: integration_test::scenario_id!(),
        actions: vec![
            NewNode {
                go_config: Some(LEGACY_RUST_CONFIG.into()),
                expected_data: json!({}),
                ..Default::default()
            }
            .into(),
            PeerInfo {
                expected_data: json!({ "addresses": [m::substring("@127.0.0.1:")] }),
                ..Default::default()
            }
            .into(),
            introspection().into(),
        ],
        ..Default::default()
    }
    .execute();
}

#[test]
#[mantra_macros::req_test("defra.cli.config.legacy_rust_net")]
fn a_legacy_allowlist_must_be_migratable() {
    for (replacement, reason) in [
        ("  iroh_allowed_peers: null", "expected a list"),
        ("  iroh_allowed_peers: [42]", "entry 1 must be a string"),
        (
            "  iroh_allowed_peers: ['d75a980182b10ab7d54bfed3c964073a0ee172f3daa62325af021a68f707511a', abc]",
            "entry 2 (\"abc\"): invalid peer ID: invalid pinc peer ID: a node id is 64 lowercase hex characters",
        ),
        (
            "  iroh_allowed_peers: ['d75a980182b10ab7d54bfed3c964073a0ee172f3daa62325af021a68f707511a']
  pinc_allowed_peers: []",
            "the lists differ",
        ),
    ] {
        let config = LEGACY_RUST_CONFIG.replace("  iroh_allowed_peers: []", replacement);
        TestCase {
            id: integration_test::scenario_id!(),
            actions: vec![NewNode {
                go_config: Some(config),
                expected_error: Some(format!(
                    "config.yaml: cannot migrate net.iroh_allowed_peers: {reason}; set net.pinc_allowed_peers to the intended pinc peer IDs and remove net.iroh_allowed_peers"
                )),
                ..Default::default()
            }
            .into()],
            ..Default::default()
        }
        .execute();
    }
}

#[test]
#[mantra_macros::req_test("defra.cli.config.legacy_rust_net")]
fn a_malformed_current_allowlist_fails_the_load() {
    for (current, reason) in [
        ("null", "expected a list"),
        ("[42]", "entry 1 must be a string"),
        (
            "[abc]",
            "entry 1 (\"abc\"): invalid peer ID: invalid pinc peer ID: a node id is 64 lowercase hex characters",
        ),
    ] {
        let config = LEGACY_RUST_CONFIG.replace(
            "  pinc_hubs: []",
            &format!("  pinc_allowed_peers: {current}\n  pinc_hubs: []"),
        );
        TestCase {
            id: integration_test::scenario_id!(),
            actions: vec![NewNode {
                go_config: Some(config),
                expected_error: Some(format!(
                    "config.yaml: invalid net.pinc_allowed_peers: {reason}"
                )),
                ..Default::default()
            }
            .into()],
            ..Default::default()
        }
        .execute();
    }
}

fn restricted_peer_scenario(id: &'static str, replacement: &str) {
    let config = LEGACY_RUST_CONFIG.replace("  iroh_allowed_peers: []", replacement);
    let dial = ConnectPeers {
        target: DEFAULT_NODE.into(),
        common: Common {
            node: Some("db1".into()),
            ..Default::default()
        },
        ..Default::default()
    };
    TestCase {
        id,
        client_types: Some(&[integration_test::ClientType::InProcess]),
        actions: vec![
            NewNode {
                go_config: Some(config),
                ..Default::default()
            }
            .into(),
            NewNode {
                network: true,
                default_pinc_bind: true,
                common: dial.common.clone(),
                ..Default::default()
            }
            .into(),
            ConnectPeers {
                expected_error: Some("the peer closed during the handshake".into()),
                ..dial.clone()
            }
            .into(),
            ActivePeers {
                expected_data: json!({"addresses": []}),
                ..Default::default()
            }
            .into(),
            AllowStreamPeer {
                target: "db1".into(),
                ..Default::default()
            }
            .into(),
            dial.into(),
            ActivePeers {
                expected_data: json!({"addresses": [m::substring("@127.0.0.1:")]}),
                common: Common {
                    eventually: Some(Eventually::default()),
                    ..Default::default()
                },
                ..Default::default()
            }
            .into(),
        ],
        ..Default::default()
    }
    .execute();
}

#[test]
#[mantra_macros::req_test("defra.cli.config.legacy_rust_net")]
fn a_legacy_allowlist_restricts_inbound_peers() {
    restricted_peer_scenario(integration_test::scenario_id!(),
        "  iroh_allowed_peers: ['d75a980182b10ab7d54bfed3c964073a0ee172f3daa62325af021a68f707511a']");
}

#[test]
#[mantra_macros::req_test("defra.cli.config.legacy_rust_net")]
fn an_empty_legacy_allowlist_preserves_the_current_restriction() {
    restricted_peer_scenario(
        integration_test::scenario_id!(),
        "  iroh_allowed_peers: []
  pinc_allowed_peers: ['d75a980182b10ab7d54bfed3c964073a0ee172f3daa62325af021a68f707511a']",
    );
}

#[test]
#[mantra_macros::req_test("defra.cli.config.legacy_rust_net")]
fn an_equivalent_legacy_allowlist_preserves_the_current_restriction() {
    let peer = "d75a980182b10ab7d54bfed3c964073a0ee172f3daa62325af021a68f707511a";
    let other = "d75a980182b10ab7d54bfed3c964073a0ee172f3daa62325af021a68f707511b";
    restricted_peer_scenario(
        integration_test::scenario_id!(),
        &format!(
            "  iroh_allowed_peers: ['{peer}', '{other}', '{peer}']\n  pinc_allowed_peers: ['{}', '{}']",
            other.to_uppercase(),
            peer.to_uppercase()
        ),
    );
}

#[test]
#[mantra_macros::req_test("defra.cli.config.legacy_rust_net")]
fn legacy_net_migrations_warn() {
    let peer = "d75a980182b10ab7d54bfed3c964073a0ee172f3daa62325af021a68f707511a";
    for (replacement, expected) in [
        (
            format!("  iroh_allowed_peers: ['{peer}']\n"),
            "net.iroh_allowed_peers migrated to net.pinc_allowed_peers; move the setting there and remove net.iroh_allowed_peers",
        ),
        (
            format!("  iroh_allowed_peers: []\n  pinc_allowed_peers: ['{peer}']\n"),
            "net.iroh_allowed_peers is empty and ignored; net.pinc_allowed_peers is unchanged",
        ),
        (
            format!(
                "  iroh_allowed_peers: ['{peer}']\n  pinc_allowed_peers: ['{}']\n",
                peer.to_uppercase()
            ),
            "net.iroh_allowed_peers matches net.pinc_allowed_peers and is ignored; remove net.iroh_allowed_peers",
        ),
    ] {
        let config = LEGACY_RUST_CONFIG
            .replace("  p2p_disabled: false", "  p2p_disabled: true")
            .replace("  iroh_allowed_peers: []", &replacement);
        TestCase {
            id: integration_test::scenario_id!(),
            actions: vec![NewNode {
                go_config: Some(config),
                expected_data: json!({
                    "configWarnings": m::contains(json!([
                        expected,
                        "net.p2p_addresses is ignored: set net.pinc_bind_addr and net.pinc_bind_port instead",
                        "net.iroh_bind_addr is null and ignored; net.pinc_bind_addr is unchanged",
                        "net.iroh_bind_port is null and ignored; net.pinc_bind_port is unchanged",
                        "net.max_msg_size is ignored: pinc has no equivalent setting",
                        "net.transport is ignored: pinc is the only transport",
                        "net.iroh_relay_server is ignored: run defradb hub and set net.pinc_hubs",
                    ])),
                }),
                ..Default::default()
            }
            .into()],
            ..Default::default()
        }
        .execute();
    }
}

/// A flag is the effective value: a malformed current list in the file does
/// not fail the start, and the flag's list is what admits peers. db0's file
/// still names `iroh_allowed_peers`, as every pre-#3415 file does, so the
/// migration runs over the malformed current list before the flag replaces it.
#[test]
#[mantra_macros::req_test("defra.cli.config.legacy_rust_net")]
fn a_flag_replaces_a_malformed_current_allowlist() {
    let config = LEGACY_RUST_CONFIG.replace(
        "  pinc_hubs: []",
        "  pinc_allowed_peers: [not-a-peer]\n  pinc_hubs: []",
    );
    let dial = ConnectPeers {
        target: DEFAULT_NODE.into(),
        common: Common {
            node: Some("db1".into()),
            ..Default::default()
        },
        ..Default::default()
    };
    TestCase {
        id: integration_test::scenario_id!(),
        client_types: Some(&[integration_test::ClientType::InProcess]),
        actions: vec![
            NewNode {
                go_config: Some(config),
                start_args: vec![
                    "--pinc-allowed-peers".into(),
                    "d75a980182b10ab7d54bfed3c964073a0ee172f3daa62325af021a68f707511a".into(),
                ],
                ..Default::default()
            }
            .into(),
            NewNode {
                network: true,
                default_pinc_bind: true,
                common: dial.common.clone(),
                ..Default::default()
            }
            .into(),
            // The flag's list is in force, so a peer it does not name is
            // refused: the file's malformed list neither failed the start nor
            // left the endpoint open.
            ConnectPeers {
                expected_error: Some("the peer closed during the handshake".into()),
                ..dial
            }
            .into(),
        ],
        ..Default::default()
    }
    .execute();
}

/// A `--pinc-bind-addr` and `--pinc-bind-port` flag replace a malformed
/// `net.pinc_bind_*` in the file, and the node binds the flag's value.
#[test]
#[mantra_macros::req_test("defra.cli.config.legacy_rust_net")]
fn a_flag_replaces_a_malformed_current_bind() {
    let port = edge::testing::reserved_loopback().port();
    let config = LEGACY_RUST_CONFIG
        .replace(
            "iroh_bind_addr: null",
            "iroh_bind_addr: null\n  pinc_bind_addr: not-an-ip",
        )
        .replace(
            "iroh_bind_port: null",
            "iroh_bind_port: null\n  pinc_bind_port: not-a-port",
        );
    TestCase {
        id: integration_test::scenario_id!(),
        actions: vec![
            NewNode {
                go_config: Some(config),
                start_args: vec![
                    "--pinc-bind-addr".into(),
                    "127.0.0.1".into(),
                    "--pinc-bind-port".into(),
                    port.to_string().into(),
                ],
                ..Default::default()
            }
            .into(),
            PeerInfo {
                expected_data: json!({ "addresses": [m::substring(&format!("@127.0.0.1:{port}"))] }),
                ..Default::default()
            }
            .into(),
        ],
        ..Default::default()
    }
    .execute();
}

/// A file the loader refuses and a `--pinc-allowed-peers` flag it refuses
/// too: neither value is in effect, so the flag's own refusal is the one to
/// report, with the endpoint's words rather than the loader's.
#[test]
#[mantra_macros::req_test("defra.cli.config.legacy_rust_net")]
fn a_malformed_flag_allowlist_fails_the_start() {
    let config = LEGACY_RUST_CONFIG.replace(
        "  pinc_hubs: []",
        "  pinc_allowed_peers: [not-a-peer]\n  pinc_hubs: []",
    );
    TestCase {
        id: integration_test::scenario_id!(),
        actions: vec![NewNode {
            go_config: Some(config),
            start_args: vec!["--pinc-allowed-peers".into(), "also-not-a-peer".into()],
            process: Some(ProcessBinary::Rust),
            expected_error: Some(
                "invalid config: invalid pinc allowlist entry also-not-a-peer: ".into(),
            ),
            ..Default::default()
        }
        .into()],
        client_types: Some(&[ClientType::RustHttp, ClientType::Cli]),
        ..Default::default()
    }
    .execute();
}

#[test]
#[mantra_macros::req_test("defra.cli.config.legacy_rust_net")]
fn legacy_bind_settings_migrate() {
    let port = edge::testing::reserved_loopback().port();
    for (bind, addresses) in [
        (
            "0.0.0.0",
            m::all(json!([
                m::nonempty(),
                m::not(json!([m::substring("@127.0.0.1:")])),
            ])),
        ),
        (
            "127.0.0.1",
            json!([m::substring(&format!("@127.0.0.1:{port}"))]),
        ),
    ] {
        let config = LEGACY_RUST_CONFIG
            .replace("iroh_bind_addr: null", &format!("iroh_bind_addr: {bind}"))
            .replace("iroh_bind_port: null", &format!("iroh_bind_port: {port}"));
        TestCase {
            id: integration_test::scenario_id!(),
            actions: vec![
                NewNode {
                    go_config: Some(config),
                    ..Default::default()
                }
                .into(),
                PeerInfo {
                    expected_data: json!({"addresses": addresses}),
                    ..Default::default()
                }
                .into(),
            ],
            ..Default::default()
        }
        .execute();
    }
}

#[test]
#[mantra_macros::req_test("defra.cli.config.legacy_rust_net")]
fn legacy_bind_values_preserve_current_settings() {
    let port = edge::testing::reserved_loopback().port();
    for (legacy_addr, legacy_port, current_addr, current_port, address) in [
        (
            "null",
            "null".to_string(),
            "0.0.0.0",
            port,
            json!(m::all(json!([
                m::nonempty(),
                m::not(json!([m::substring("@127.0.0.1:")])),
            ]))),
        ),
        (
            "null",
            "null".to_string(),
            "127.0.0.1",
            port,
            json!([m::substring(&format!("@127.0.0.1:{port}"))]),
        ),
        (
            "127.0.0.1",
            port.to_string(),
            "127.0.0.1",
            port,
            json!([m::substring(&format!("@127.0.0.1:{port}"))]),
        ),
        (
            "'0:0:0:0:0:0:0:0'",
            port.to_string(),
            "'::'",
            port,
            m::all(json!([
                m::nonempty(),
                m::not(json!([m::substring("@127.0.0.1:")])),
            ])),
        ),
    ] {
        let config = LEGACY_RUST_CONFIG
            .replace(
                "iroh_bind_addr: null",
                &format!("iroh_bind_addr: {legacy_addr}\n  pinc_bind_addr: {current_addr}"),
            )
            .replace(
                "iroh_bind_port: null",
                &format!("iroh_bind_port: {legacy_port}\n  pinc_bind_port: {current_port}"),
            );
        TestCase {
            id: integration_test::scenario_id!(),
            actions: vec![
                NewNode {
                    go_config: Some(config),
                    ..Default::default()
                }
                .into(),
                PeerInfo {
                    expected_data: json!({ "addresses": address }),
                    ..Default::default()
                }
                .into(),
            ],
            ..Default::default()
        }
        .execute();
    }
}

#[test]
#[mantra_macros::req_test("defra.cli.config.legacy_rust_net")]
fn conflicting_legacy_bind_settings_fail_the_load() {
    for (key, legacy, current) in [
        ("addr", "'::1'", "127.0.0.1"),
        ("port", "9171", "0"),
        ("port", "9171", "null"),
    ] {
        let config = LEGACY_RUST_CONFIG.replace(
            &format!("iroh_bind_{key}: null"),
            &format!("iroh_bind_{key}: {legacy}\n  pinc_bind_{key}: {current}"),
        );
        TestCase {
            id: integration_test::scenario_id!(),
            actions: vec![NewNode {
                go_config: Some(config),
                expected_error: Some(format!(
                    "config.yaml: cannot migrate net.iroh_bind_{key}: conflicts with net.pinc_bind_{key}; set net.pinc_bind_{key} to the intended bind value and remove net.iroh_bind_{key}"
                )),
                ..Default::default()
            }
            .into()],
            ..Default::default()
        }
        .execute();
    }
}

#[test]
#[mantra_macros::req_test("defra.cli.config.legacy_rust_net")]
fn malformed_legacy_bind_settings_fail_the_load() {
    for (key, value) in [("addr", "not-an-ip"), ("port", "not-a-port")] {
        let config = LEGACY_RUST_CONFIG.replace(
            &format!("iroh_bind_{key}: null"),
            &format!("iroh_bind_{key}: {value}"),
        );
        TestCase {
            id: integration_test::scenario_id!(),
            actions: vec![NewNode {
                go_config: Some(config),
                expected_error: Some(format!("config.yaml: invalid net.iroh_bind_{key}:")),
                ..Default::default()
            }
            .into()],
            ..Default::default()
        }
        .execute();
    }
}

#[test]
#[mantra_macros::req_test("defra.cli.config.legacy_rust_net")]
fn malformed_current_bind_settings_name_the_current_setting() {
    for (key, current, valid_legacy) in [
        ("addr", "not-an-ip", "127.0.0.1"),
        ("port", "not-a-port", "9171"),
    ] {
        for legacy in ["null", valid_legacy] {
            let config = LEGACY_RUST_CONFIG.replace(
                &format!("iroh_bind_{key}: null"),
                &format!("iroh_bind_{key}: {legacy}\n  pinc_bind_{key}: {current}"),
            );
            TestCase {
                id: integration_test::scenario_id!(),
                actions: vec![NewNode {
                    go_config: Some(config),
                    expected_error: Some(format!("config.yaml: invalid net.pinc_bind_{key}:")),
                    ..Default::default()
                }
                .into()],
                ..Default::default()
            }
            .execute();
        }
    }
}

/// A misspelt allowlist key fails the load, naming the key.
#[test]
#[mantra_macros::req_test("defra.cli.config.unknown_net_key")]
fn an_unknown_net_key_fails_the_load() {
    let config = go_config("/ip4/127.0.0.1/tcp/9171", false).replace(
        "    relay: false\n",
        "    relay: false\n    pinc_allowed_peer:\n        - abc\n",
    );
    TestCase {
        id: integration_test::scenario_id!(),
        actions: vec![NewNode {
            go_config: Some(config),
            expected_error: Some("unknown field `pinc_allowed_peer`, expected one of".into()),
            ..Default::default()
        }
        .into()],
        ..Default::default()
    }
    .execute();
}
