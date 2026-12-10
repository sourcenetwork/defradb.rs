//! Where a node's pinc endpoint binds when it names no bind: an embedder on
//! loopback, `defradb start` on loopback on port 9171. And what `defradb
//! start` checks and reports of its pinc settings.

use integration_test::actions::{
    AddCollection, AddDoc, AddReplicator, NewNode, NodeOptions, PeerInfo, Request, Restart,
    WaitForPeersEvents, WaitForSync,
};
use integration_test::m;
use integration_test::nodes::ProcessBinary;
use integration_test::scenario::{captures, Common, Text};
use integration_test::test_case::TestCase;
use integration_test::ClientType;
use serde_json::json;

/// A peer id no node in these tests holds.
const PEER_ID: &str = "ae58ff8833241ac82d6ff7611046ed67b5072d142c588d0063e942d9a75502b6";

fn on(node: &str) -> Common {
    Common {
        node: Some(node.into()),
        ..Default::default()
    }
}

/// db1 is started as `defradb start --pinc-bind-addr 127.0.0.1` is, with no
/// port, and restarted the same way: it binds 9171 both times, so db0's
/// replicator reaches it at the address it was given before the restart,
/// with no new connect.
#[test]
#[mantra_macros::req_test("defra.cli.pinc.default_port")]
fn a_cli_node_restarted_on_the_default_port_is_reached_by_its_replicator() {
    let users = || AddCollection {
        sdl: "type Users { Name: String }".into(),
        ..Default::default()
    };
    TestCase::from_actions(vec![
        NewNode {
            network: true,
            database_dir: Some(String::new()),
            common: on("db0"),
            ..Default::default()
        }
        .into(),
        NewNode {
            start_args: vec!["--pinc-bind-addr".into(), "127.0.0.1".into()],
            cli_default_port: true,
            database_dir: Some(String::new()),
            common: on("db1"),
            ..Default::default()
        }
        .into(),
        PeerInfo {
            expected_data: json!({ "addresses": [m::substring("@127.0.0.1:9171")] }),
            common: on("db1"),
            ..Default::default()
        }
        .into(),
        AddCollection {
            common: on("db0"),
            ..users()
        }
        .into(),
        AddCollection {
            common: on("db1"),
            ..users()
        }
        .into(),
        WaitForPeersEvents {
            start: true,
            common: on("db0"),
            ..Default::default()
        }
        .into(),
        AddReplicator {
            target: "db1".into(),
            common: on("db0"),
            ..Default::default()
        }
        .into(),
        Restart {
            stop: true,
            common: on("db1"),
            ..Default::default()
        }
        .into(),
        Restart {
            common: on("db1"),
            ..Default::default()
        }
        .into(),
        WaitForPeersEvents {
            start: true,
            common: on("db1"),
            ..Default::default()
        }
        .into(),
        PeerInfo {
            expected_data: json!({ "addresses": [m::substring("@127.0.0.1:9171")] }),
            common: on("db1"),
            ..Default::default()
        }
        .into(),
        AddDoc {
            collection: "Users".into(),
            doc_map: Some(json!({ "Name": "John" })),
            common: Common {
                capture: captures([("doc", "/docID")]),
                ..on("db0")
            },
            ..Default::default()
        }
        .into(),
        WaitForSync {
            doc_id: Some(Text::reference("doc")),
            common: Common {
                capture: captures([("head", "/cid")]),
                ..on("db0")
            },
            ..Default::default()
        }
        .into(),
        WaitForSync {
            doc_id: Some(Text::reference("doc")),
            cid: Some(Text::reference("head")),
            expected_data: json!({}),
            common: on("db1"),
            ..Default::default()
        }
        .into(),
        Request {
            request: "query { Users { Name } }".into(),
            expected_data: json!({ "Users": [{ "Name": "John" }] }),
            common: on("db1"),
            ..Default::default()
        }
        .into(),
    ])
    .execute();
}

/// A node keeping `defra-node`'s default bind binds loopback, as `defradb
/// start` does: its peer info lists a loopback address, which a node bound
/// on every interface never lists.
#[test]
#[mantra_macros::req_test("defra.cli.pinc.embedder_bind")]
fn a_node_that_names_no_bind_binds_loopback() {
    TestCase::from_actions(vec![
        NewNode {
            network: true,
            default_pinc_bind: true,
            ..Default::default()
        }
        .into(),
        PeerInfo {
            expected_data: json!({ "addresses": [m::substring("@127.0.0.1:")] }),
            ..Default::default()
        }
        .into(),
    ])
    .execute();
}

/// `defradb start <args>` refuses its flags with `error`: the node is the
/// CLI binary's process, so its own config check refuses them before the
/// node starts. rust-http and cli only.
fn start_is_refused(id: &'static str, args: Vec<String>, error: &str) {
    TestCase {
        id,
        actions: vec![NewNode {
            start_args: args.into_iter().map(Text::from).collect(),
            process: Some(ProcessBinary::Rust),
            expected_error: Some(error.into()),
            ..Default::default()
        }
        .into()],
        client_types: Some(&[ClientType::RustHttp, ClientType::Cli]),
        ..Default::default()
    }
    .execute();
}

#[test]
#[mantra_macros::req_test("defra.cli.pinc.config_check")]
fn an_allowlist_entry_that_is_no_peer_id_fails_the_start() {
    start_is_refused(
        integration_test::scenario_id!(),
        vec!["--pinc-allowed-peers".into(), "not-a-peer".into()],
        "invalid config: invalid pinc allowlist entry not-a-peer: ",
    );
}

#[test]
#[mantra_macros::req_test("defra.cli.pinc.config_check")]
fn a_fifth_hub_fails_the_start() {
    let hubs: Vec<String> = (0..5)
        .map(|i| format!("{PEER_ID}@127.0.0.1:{}", 4000 + i))
        .collect();
    start_is_refused(
        integration_test::scenario_id!(),
        vec!["--pinc-hubs".into(), hubs.join(",")],
        "invalid config: a pinc node names at most 4 hubs, not 5",
    );
}

/// A node run as the `defradb start` process answers `GET
/// /api/v0/node/options` with a `P2P` section of pinc's settings, one
/// `<redacted>` per entry (the hub is the harness's) and none of Go's libp2p
/// keys, and pinc's block sync timeout. The node is the CLI binary, so the
/// test reaches its own HTTP server: rust-http and cli only. It logs errors
/// alone, and is still reached: the harness does not need its INFO lines.
#[test]
#[mantra_macros::req_test("defra.cli.pinc.node_options")]
fn a_cli_node_reports_its_pinc_settings_in_its_options() {
    let start_args = [
        "--pinc-bind-addr",
        "127.0.0.1",
        "--pinc-public-addrs",
        "203.0.113.7:9171",
        "--pinc-allowed-peers",
        PEER_ID,
        "--p2p-block-sync-timeout",
        "40",
        "--log-level",
        "error",
        // P2P on, as the pinc settings this test reads are only there for:
        // a process node takes the scenario's own network when nothing names
        // P2P, and asks for none by default.
        "--no-p2p=false",
    ];
    TestCase {
        id: integration_test::scenario_id!(),
        actions: vec![
            NewNode {
                start_args: start_args.into_iter().map(Text::from).collect(),
                process: Some(ProcessBinary::Rust),
                ..Default::default()
            }
            .into(),
            NodeOptions {
                expected_data: m::object(json!({
                    "DisableP2P": false,
                    "DB": m::object(json!({ "P2PBlockSyncTimeout": 40_000_000_000u64 })),
                    "P2P": {
                        "BindAddress": "<redacted>",
                        "PublicAddresses": ["<redacted>"],
                        "BootstrapPeers": [],
                        "Hubs": ["<redacted>"],
                        "AllowedPeers": ["<redacted>"],
                        "EnableClearBackoffOnRetry": false,
                        "PrivateKey": "<redacted>",
                    },
                })),
                ..Default::default()
            }
            .into(),
        ],
        client_types: Some(&[ClientType::RustHttp, ClientType::Cli]),
        ..Default::default()
    }
    .execute();
}

/// The flags `defradb start` is given replace the file's settings before
/// they are checked: db0's file names two entries that are no peer id, and
/// its `--pinc-allowed-peers` the one it admits, with P2P on so the check
/// and the pinc endpoint run; db1's file names the same,
/// and `--no-p2p` turns P2P off. Both start. The file also keeps the
/// pre-#3415 `iroh_allowed_peers`, which makes the loader read the malformed
/// current list, so a start that fails there proves the check was not left
/// for the flags (`defra.cli.config.legacy_rust_net`).
#[test]
#[mantra_macros::req_test("defra.cli.pinc.config_check")]
fn a_flag_replaces_an_allowlist_its_file_would_refuse() {
    let file = "net:\n  iroh_allowed_peers: []\n  pinc_allowed_peers:\n    - not-a-peer\n    - also-not-a-peer\n";
    let node = |name: &str, args: &[&str]| NewNode {
        go_config: Some(file.into()),
        start_args: args.iter().map(|arg| Text::from(*arg)).collect(),
        process: Some(ProcessBinary::Rust),
        common: on(name),
        ..Default::default()
    };
    TestCase {
        id: integration_test::scenario_id!(),
        actions: vec![
            node("db0", &["--no-p2p=false", "--pinc-allowed-peers", PEER_ID]).into(),
            NodeOptions {
                expected_data: m::object(json!({
                    "DisableP2P": false,
                    "P2P": m::object(json!({ "AllowedPeers": ["<redacted>"] })),
                })),
                common: on("db0"),
                ..Default::default()
            }
            .into(),
            node("db1", &["--no-p2p"]).into(),
            NodeOptions {
                expected_data: m::object(json!({ "DisableP2P": true })),
                common: on("db1"),
                ..Default::default()
            }
            .into(),
        ],
        client_types: Some(&[ClientType::RustHttp, ClientType::Cli]),
        ..Default::default()
    }
    .execute();
}
