use clap::Parser;
use integration_test::actions::{NewNode, PeerInfo, Request};
use integration_test::m;
use integration_test::test_case::TestCase;
use serde_json::json;

const LEGACY_CONFIG: &str = r#"
net:
  p2p_disabled: false
  p2p_addresses: [/ip4/127.0.0.1/tcp/9171]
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
  iroh_relay_server: null
  iroh_max_concurrent_multipath_paths: null
  p2p_rate_limit_burst: 500
  p2p_rate_limit_rate: 50.0
  p2p_max_doc_sync_request_doc_ids: 1000
  p2p_max_pending_dags: 1000
  p2p_rebroadcast_on_merge: false
  p2p_push_queue_capacity: 1024
  p2p_push_queue_byte_capacity: 33554432
  p2p_max_active_pushes_per_peer: 4
"#;

#[test]
#[mantra_macros::req_test("defra.cli.config.legacy_rust_p2p")]
fn a_legacy_rust_config_starts_on_pinc() {
    TestCase {
        id: integration_test::scenario_id!(),
        actions: vec![
            NewNode {
                go_config: Some(LEGACY_CONFIG.into()),
                ..Default::default()
            }
            .into(),
            PeerInfo {
                expected_data: json!({ "addresses": [m::substring("@127.0.0.1:")] }),
                ..Default::default()
            }
            .into(),
            Request {
                request: "query { __schema { queryType { name } } }".into(),
                expected_data: json!({ "__schema": { "queryType": { "name": "Query" } } }),
                ..Default::default()
            }
            .into(),
        ],
        ..Default::default()
    }
    .execute();

    let root = tempfile::tempdir().unwrap();
    std::fs::write(root.path().join("config.yaml"), LEGACY_CONFIG).unwrap();
    let args = cli::cli::Cli::parse_from([
        "defradb",
        "--rootdir",
        root.path().to_str().unwrap(),
        "version",
    ]);
    let config = cli::config::Config::load(&args).unwrap();
    assert_eq!(config.ignored_keys.len(), 23);
    for warning in [
        "net.p2p_addresses is ignored: set net.pinc_bind_addr and net.pinc_bind_port instead",
        "net.transport is ignored: pinc is the only transport",
        "net.max_msg_size is ignored: pinc has no equivalent setting",
        "net.iroh_allowed_peers is empty and ignored; net.pinc_allowed_peers is unchanged",
        "net.iroh_bind_addr is null and ignored; net.pinc_bind_addr is unchanged",
        "net.iroh_bind_port is null and ignored; net.pinc_bind_port is unchanged",
    ] {
        assert!(
            config.ignored_keys.iter().any(|actual| actual == warning),
            "{warning}"
        );
    }
}
