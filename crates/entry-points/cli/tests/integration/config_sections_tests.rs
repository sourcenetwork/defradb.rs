//! Tests for configuration section structs

use cli::config::{
    ApiConfig, DatastoreConfig, DatastoreType, KeyringBackend, KeyringConfig, LogConfig, LogFormat,
    LogLevel, LogOutput, NetConfig,
};
use cli::error::Error;
use storage::backends::DurabilityMode;

#[test]
fn test_log_config_defaults() {
    let config = LogConfig::default();
    assert_eq!(config.level, LogLevel::Info);
    assert_eq!(config.output, LogOutput::Stderr);
    assert_eq!(config.format, LogFormat::Text);
    assert!(!config.stacktrace);
    assert!(!config.source);
    assert!(!config.color_disabled);
    assert!(config.overrides.is_empty());
}

#[test]
fn test_api_config_defaults() {
    let config = ApiConfig::default();
    assert_eq!(config.address, "127.0.0.1:9181");
    assert!(config.allowed_origins.is_empty());
    assert!(config.pubkey_path.is_empty());
    assert!(config.privkey_path.is_empty());
    assert_eq!(config.query_max_depth, query::DEFAULT_MAX_QUERY_DEPTH);
    assert_eq!(config.query_max_width, query::DEFAULT_MAX_QUERY_WIDTH);
    assert_eq!(
        config.query_max_filter_depth,
        query::DEFAULT_MAX_FILTER_DEPTH
    );
    assert_eq!(
        config.query_max_fragment_nesting,
        query::DEFAULT_MAX_FRAGMENT_NESTING
    );
    assert_eq!(config.query_max_join_rows, query::DEFAULT_MAX_JOIN_ROWS);
    assert!(config.compiled_queries);
    assert!(config.compiled_query_sharing);
    assert_eq!(
        config.compiled_query_cache_bytes,
        db::compiled_queries::DEFAULT_CACHE_BYTES
    );
}

#[test]
fn test_api_config_reads_compiled_queries_from_yaml() {
    let config: ApiConfig =
        serde_saphyr::from_str(
            "compiled_queries: false\ncompiled_query_sharing: false\ncompiled_query_cache_bytes: 33554432\n",
        )
            .expect("api config loads");
    assert!(!config.compiled_queries);
    assert!(!config.compiled_query_sharing);
    assert_eq!(config.compiled_query_cache_bytes, 33_554_432);
}

#[cfg(feature = "postgres")]
#[test]
fn test_api_config_reads_pg_join_memory_bytes_from_yaml() {
    for bytes in [0, 131072] {
        let config: ApiConfig =
            serde_saphyr::from_str(&format!("pg_join_memory_bytes: {bytes}\n")).unwrap();
        assert_eq!(config.pg_join_memory_bytes, bytes);
    }
}

#[test]
fn test_api_config_reads_query_max_join_rows_from_yaml() {
    let config: ApiConfig =
        serde_saphyr::from_str("query_max_join_rows: 5000\n").expect("api config loads");
    assert_eq!(config.query_max_join_rows, 5000);
}

#[test]
fn test_datastore_config_defaults() {
    let config = DatastoreConfig::default();
    assert_eq!(config.store, DatastoreType::Regolith);
    assert_eq!(config.path, "data");
    assert_eq!(config.max_txn_retries, 5);
    assert_eq!(config.valuelogfilesize, None);
    assert!(!config.no_encryption);
    assert!(!config.no_signing);
    assert_eq!(config.default_key_type, "secp256k1");
    assert_eq!(config.durability, DurabilityMode::Immediate);
}

#[test]
fn test_net_config_defaults() {
    let config = NetConfig::default();
    assert!(!config.p2p_disabled);
    assert!(config.peers.is_empty());
    assert_eq!(config.pinc_bind_addr, None);
    assert_eq!(config.pinc_bind_port, None);
    assert!(config.pinc_public_addrs.is_empty());
    // Unset, the endpoint binds loopback, as Go's default does, on Go's
    // default port.
    assert_eq!(
        config.pinc_bind(),
        std::net::SocketAddr::from(([127, 0, 0, 1], 9171))
    );
    assert!(config.pinc_allowed_peers.is_empty());
    assert!(config.pinc_hubs.is_empty());
    assert_eq!(config.pinc_max_connections, 64);
}

#[test]
fn test_keyring_config_defaults() {
    let config = KeyringConfig::default();
    assert_eq!(config.backend, KeyringBackend::File);
    assert_eq!(config.path, "keys");
    assert_eq!(config.namespace, "defradb");
    assert!(!config.disabled);
}

#[test]
fn test_api_config_validate_valid_address() {
    let config = ApiConfig::default();
    assert!(config.validate().is_ok());
}

#[test]
fn test_api_config_validate_invalid_address() {
    let config = ApiConfig {
        address: "not-an-address".to_string(),
        ..Default::default()
    };
    let result = config.validate();
    assert!(matches!(result, Err(Error::InvalidApiAddress(addr, _)) if addr == "not-an-address"));
}

#[test]
fn test_api_config_validate_incomplete_tls_pubkey_only() {
    let config = ApiConfig {
        pubkey_path: "/path/to/pub.key".to_string(),
        ..Default::default()
    };
    let result = config.validate();
    assert!(matches!(result, Err(Error::IncompleteTlsConfig)));
}

#[test]
fn test_api_config_validate_incomplete_tls_privkey_only() {
    let config = ApiConfig {
        privkey_path: "/path/to/priv.key".to_string(),
        ..Default::default()
    };
    let result = config.validate();
    assert!(matches!(result, Err(Error::IncompleteTlsConfig)));
}

#[test]
fn test_api_config_validate_complete_tls() {
    let config = ApiConfig {
        pubkey_path: "/path/to/pub.key".to_string(),
        privkey_path: "/path/to/priv.key".to_string(),
        ..Default::default()
    };
    assert!(config.validate().is_ok());
}

#[cfg(feature = "postgres")]
#[test]
fn test_api_config_require_postgres_tls_needs_certificates() {
    let config = ApiConfig {
        pg_require_tls: true,
        ..Default::default()
    };
    assert!(config.validate().is_ok());
    let result = config.validate_pg_tls();
    assert!(matches!(
        result,
        Err(Error::InvalidConfig(message))
            if message.contains("api.pg_require_tls") && message.contains("api.pubkey_path")
    ));
}

#[cfg(feature = "postgres")]
#[test]
fn pg_require_tls_in_config_file_is_checked_on_the_effective_start_config() {
    use clap::Parser;
    let root = tempfile::tempdir().unwrap();
    std::fs::write(
        root.path().join("config.yaml"),
        "api:\n  pg_require_tls: true\n",
    )
    .unwrap();
    let effective = |flags: &[&str]| {
        let mut argv = vec![
            "defradb",
            "--rootdir",
            root.path().to_str().unwrap(),
            "start",
        ];
        argv.extend_from_slice(flags);
        let cli = cli::cli::Cli::try_parse_from(argv).unwrap();
        let mut config =
            cli::config::Config::load(&cli).expect("start flags or certs/ may still supply TLS");
        let cli::cli::Command::Start(args) = cli.command else {
            panic!("expected start command");
        };
        args.apply_to_config(&mut config).unwrap();
        config
    };

    assert!(effective(&[]).api.validate_pg_tls().is_err());
    assert!(effective(&["--pg-require-tls=false"])
        .api
        .validate_pg_tls()
        .is_ok());
    let with_certificates = effective(&["--pubkeypath=server.crt", "--privkeypath=server.key"]);
    assert!(with_certificates.api.pg_require_tls);
    assert!(with_certificates.api.validate_pg_tls().is_ok());
}

#[test]
fn test_api_config_tls_enabled_false_by_default() {
    let config = ApiConfig::default();
    assert!(!config.tls_enabled());
}

#[test]
fn test_api_config_tls_enabled_true_when_configured() {
    let config = ApiConfig {
        pubkey_path: "/path/to/pub.key".to_string(),
        privkey_path: "/path/to/priv.key".to_string(),
        ..Default::default()
    };
    assert!(config.tls_enabled());
}

#[test]
fn test_api_config_tls_enabled_false_partial_config() {
    let config = ApiConfig {
        pubkey_path: "/path/to/pub.key".to_string(),
        ..Default::default()
    };
    assert!(!config.tls_enabled());
}

#[test]
fn test_net_config_validate_valid_pinc_addresses() {
    let config = NetConfig {
        peers: vec![format!("{PEER_ID}@127.0.0.1:9171")],
        pinc_hubs: vec![format!("{PEER_ID}@127.0.0.1:9172")],
        ..Default::default()
    };
    assert!(config.validate().is_ok());
}

#[test]
fn test_net_config_validate_invalid_pinc_address() {
    for config in [
        NetConfig {
            peers: vec!["/ip4/127.0.0.1/tcp/9171".to_string()],
            ..Default::default()
        },
        NetConfig {
            pinc_hubs: vec!["not-an-address".to_string()],
            ..Default::default()
        },
    ] {
        assert!(matches!(config.validate(), Err(Error::InvalidConfig(_))));
    }
}

/// The allowlist and the hub cap are checked with the config, in the words
/// the pinc endpoint would fail its start with.
#[test]
#[mantra_macros::req_test("defra.cli.pinc.config_check")]
fn test_net_config_validate_refuses_what_the_endpoint_would() {
    let config = NetConfig {
        pinc_allowed_peers: vec![PEER_ID.to_string(), "not-a-peer".to_string()],
        ..Default::default()
    };
    match config.validate() {
        Err(Error::InvalidConfig(message)) => assert!(
            message.starts_with("invalid pinc allowlist entry not-a-peer: "),
            "{message}"
        ),
        other => panic!("a malformed allowlist entry passed: {other:?}"),
    }

    let hubs = |count: u16| NetConfig {
        pinc_hubs: (0..count)
            .map(|i| format!("{PEER_ID}@127.0.0.1:{}", 4000 + i))
            .collect(),
        pinc_allowed_peers: vec![PEER_ID.to_string()],
        ..Default::default()
    };
    assert!(hubs(4).validate().is_ok());
    match hubs(5).validate() {
        Err(Error::InvalidConfig(message)) => {
            assert_eq!(message, "a pinc node names at most 4 hubs, not 5")
        }
        other => panic!("a fifth hub passed: {other:?}"),
    }
}

/// The connection limit is checked with the config against the range pinc
/// can run, so a node never starts on a table pinc would refuse.
#[test]
#[mantra_macros::req_test("defra.cli.pinc.max_connections")]
fn test_net_config_validate_refuses_a_connection_limit_pinc_cannot_run() {
    let limit = |pinc_max_connections| NetConfig {
        pinc_max_connections,
        ..Default::default()
    };
    for ok in [1, 2, 65_536] {
        assert!(limit(ok).validate().is_ok(), "{ok} was refused");
    }
    for refused in [0, 65_537] {
        match limit(refused).validate() {
            Err(Error::InvalidConfig(message)) => assert_eq!(
                message,
                format!("the pinc connection limit must be between 1 and 65536, not {refused}")
            ),
            other => panic!("a connection limit of {refused} passed: {other:?}"),
        }
    }
}

/// A node whose operator sets nothing keeps the limits a node enforced before
/// they were settings, so an upgrade changes nothing for it.
#[test]
#[mantra_macros::req_test("defra.cli.pinc.rpc_limits")]
fn test_net_config_p2p_rpc_limits_default_to_what_a_node_enforced_before() {
    let config = NetConfig::default();
    assert_eq!(config.p2p_rpc_max_calls_per_peer, 32);
    assert_eq!(config.p2p_rpc_max_streams_per_peer, 16);
    assert_eq!(config.p2p_rpc_max_transactions_per_peer, 32);
    assert_eq!(config.p2p_rpc_max_signing_per_peer, 4);
    assert_eq!(config.p2p_rpc_max_backups_per_peer, 2);
    assert_eq!(config.p2p_rpc_max_list_items, 10_000);
    assert!(config.validate().is_ok());

    let from_file: NetConfig =
        serde_saphyr::from_str("p2p_rpc_max_backups_per_peer: 1\n").expect("net config loads");
    assert_eq!(from_file.p2p_rpc_max_backups_per_peer, 1);
    assert_eq!(from_file.p2p_rpc_max_calls_per_peer, 32);
}

/// A limit that is 0 or above the total for all peers fails the config check
/// with a text naming the key (and, above the total, the total), so a node
/// never starts on a limit that means nothing.
#[test]
#[mantra_macros::req_test("defra.cli.pinc.rpc_limits")]
fn test_net_config_validate_refuses_p2p_rpc_limits_a_node_cannot_run() {
    let refused = |config: NetConfig| match config.validate() {
        Err(Error::InvalidConfig(message)) => message,
        other => panic!("a limit a node cannot run passed: {other:?}"),
    };
    let zero = "is 0: it must be at least 1, and 0 does not mean no limit";
    let message = refused(NetConfig {
        p2p_rpc_max_calls_per_peer: 0,
        ..Default::default()
    });
    assert_eq!(message, format!("p2p_rpc_max_calls_per_peer {zero}"));
    let message = refused(NetConfig {
        p2p_rpc_max_list_items: 0,
        ..Default::default()
    });
    assert_eq!(message, format!("p2p_rpc_max_list_items {zero}"));
    let message = refused(NetConfig {
        p2p_rpc_max_backups_per_peer: 9,
        ..Default::default()
    });
    assert_eq!(
        message,
        "p2p_rpc_max_backups_per_peer is 9, above the 8 backups all peers together may have at once"
    );
    let message = refused(NetConfig {
        p2p_rpc_max_signing_per_peer: 33,
        ..Default::default()
    });
    assert!(
        message.starts_with("p2p_rpc_max_signing_per_peer is 33, above the 32 "),
        "{message}"
    );
    let at_total = NetConfig {
        p2p_rpc_max_backups_per_peer: 8,
        p2p_rpc_max_calls_per_peer: 1024,
        ..Default::default()
    };
    assert!(at_total.validate().is_ok());
}

#[test]
fn test_net_config_validate_skipped_when_p2p_disabled() {
    let config = NetConfig {
        p2p_disabled: true,
        peers: vec!["not-an-address".to_string()],
        ..Default::default()
    };
    assert!(config.validate().is_ok());
}

const PEER_ID: &str = "ae58ff8833241ac82d6ff7611046ed67b5072d142c588d0063e942d9a75502b6";

/// Every node started on a pre-`Option<u64>` binary had the old 1 GiB default
/// serialized into its own `config.yaml` by `create_if_missing`. Reading it
/// back would apply a 16x compaction-target change to regolith for an
/// operator who never passed the flag, so the key must not deserialize at all.
#[test]
fn legacy_valuelogfilesize_in_a_config_file_is_ignored() {
    let yaml = r#"
store: regolith
path: data
max_txn_retries: 5
valuelogfilesize: 1073741824
no_encryption: false
no_searchable_encryption: false
no_signing: false
default_key_type: secp256k1
"#;
    let config: DatastoreConfig = serde_saphyr::from_str(yaml).expect("legacy config still loads");
    assert_eq!(
        config.valuelogfilesize, None,
        "a value written by an older binary must not be mistaken for an operator setting it"
    );
}

/// And the key must no longer be written, so the ambiguity cannot recur.
#[test]
fn valuelogfilesize_is_not_serialized_into_generated_config() {
    let yaml = serde_saphyr::to_string(&DatastoreConfig::default()).expect("serializes");
    assert!(
        !yaml.contains("valuelogfilesize"),
        "generated config.yaml must not carry the key:\n{yaml}"
    );
}

#[test]
fn generated_config_documents_store_tuning_keys() {
    let yaml = serde_saphyr::to_string(&DatastoreConfig::default()).expect("serializes");
    for key in [
        "store_profile: server",
        "memory_budget: null",
        "block_cache_size: null",
        "write_buffer_size: null",
    ] {
        assert!(
            yaml.contains(key),
            "generated config is missing {key}:\n{yaml}"
        );
    }
}

#[test]
fn test_api_config_reads_query_max_fragment_nesting_from_yaml() {
    let config: ApiConfig =
        serde_saphyr::from_str("query_max_fragment_nesting: 64\n").expect("api config loads");
    assert_eq!(config.query_max_fragment_nesting, 64);
}

#[test]
fn test_api_config_refuses_a_fragment_nesting_the_stack_cannot_hold() {
    let safe_max = query::max_fragment_nesting_for_stack(query::query_thread_stack_bytes());
    for refused in [0, safe_max + 1] {
        let config = ApiConfig {
            query_max_fragment_nesting: refused,
            ..ApiConfig::default()
        };
        let error = config.validate().unwrap_err().to_string();
        assert!(error.contains("--query-max-fragment-nesting"), "{error}");
        assert!(
            error.contains(&format!("set it from 1 to {safe_max}")),
            "{error}"
        );
    }
    let config = ApiConfig {
        query_max_fragment_nesting: safe_max,
        ..ApiConfig::default()
    };
    config.validate().unwrap();
}
