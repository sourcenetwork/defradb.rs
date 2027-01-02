//! Tests for the start command

use std::collections::BTreeSet;
use std::time::Duration;

use clap::{Args, Parser};
use cli::cli::{Cli, Command};
use cli::commands::{StartArgs, StartCommand};
use cli::config::{Config, DatastoreType};
use cli::error::Error;
#[cfg(feature = "orbis")]
use identity::Identity as _;
use storage::backends::DurabilityMode;

fn default_start_args() -> StartArgs {
    StartArgs {
        profile: false,
        peers: None,
        pinc_bind_addr: None,
        pinc_bind_port: None,
        pinc_public_addrs: None,
        pinc_hubs: None,
        pinc_hub_ca: None,
        pinc_allowed_peers: None,
        pinc_max_connections: None,
        p2p_block_sync_timeout: None,
        max_txn_retries: None,
        store: None,
        store_profile: None,
        valuelogfilesize: None,
        store_memory_budget: None,
        store_block_cache_size: None,
        store_write_buffer_size: None,
        vector_memory_budget: None,
        compact_idle_secs: None,
        compact_on_close_secs: None,
        no_p2p: None,
        allowed_origins: None,
        pubkeypath: None,
        privkeypath: None,
        no_encryption: None,
        at_rest_encryption: None,
        no_signing: None,
        default_key_type: None,
        no_searchable_encryption: None,
        identity: None,
        node_acp_owner: None,
        replicator_retry_intervals: None,
        durability: None,
        #[cfg(feature = "orbis")]
        signer_type: None,
        #[cfg(feature = "orbis")]
        signer_orbis_endpoint: None,
        #[cfg(feature = "orbis")]
        signer_orbis_derivation_id: None,
        #[cfg(feature = "orbis")]
        signer_orbis_public_key: None,
        #[cfg(feature = "orbis")]
        signer_orbis_identity: None,
        max_body_size: None,
        max_schema_size: None,
        max_backup_size: None,
        request_timeout: None,
        commit_timeout_ms: None,
        max_concurrent_requests: None,
        p2p_rate_limit_burst: None,
        p2p_rate_limit_rate: None,
        p2p_max_doc_sync_request_doc_ids: None,
        p2p_max_pending_dags: None,
        p2p_max_concurrent_dag_fetches: None,
        p2p_max_active_car_serves: None,
        p2p_max_active_completions: None,
        p2p_pending_dag_ttl_secs: None,
        p2p_rebroadcast_on_merge: None,
        p2p_push_queue_capacity: None,
        p2p_push_queue_byte_capacity: None,
        p2p_max_active_pushes_per_peer: None,
        max_merge_depth: None,
        query_timeout: None,
        no_compiled_queries: None,
        no_compiled_query_sharing: None,
        compiled_query_cache_bytes: None,
        transaction_idle_timeout: None,
        transaction_cleanup_interval: None,
        query_max_depth: None,
        query_max_width: None,
        query_max_filter_depth: None,
        query_max_fragment_nesting: None,
        query_max_join_rows: None,
        query_max_blob_response_bytes: None,
        #[cfg(feature = "postgres")]
        pg_address: None,
        #[cfg(feature = "postgres")]
        pg_require_tls: None,
        #[cfg(feature = "postgres")]
        pg_join_memory_bytes: None,
        acp_request_timeout: None,
        acp_receipt_timeout: None,
        embedding_url: None,
        embedding_model: None,
        embedding_api_key_env: None,
    }
}

#[test]
fn test_apply_to_config_invalid_store_returns_error() {
    let mut config = Config::default();
    let mut args = default_start_args();
    args.store = Some("postgres".to_string());

    let result = args.apply_to_config(&mut config);
    assert!(matches!(result, Err(Error::InvalidDatastore(s)) if s == "postgres"));
}

#[cfg(feature = "postgres")]
#[test]
#[mantra_macros::req_test("defra.query.pg_grouped_join")]
fn pg_join_memory_flag_preserves_an_explicit_zero() {
    // Parse in a child so no parallel test can see the environment override.
    if std::env::var_os("DEFRA_TEST_PG_JOIN_MEMORY").is_none() {
        let output = std::process::Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "start_tests::pg_join_memory_flag_preserves_an_explicit_zero",
            ])
            .env("DEFRA_TEST_PG_JOIN_MEMORY", "1")
            .env("DEFRA_PG_JOIN_MEMORY_BYTES", "3333")
            .output()
            .unwrap();
        let stdout = String::from_utf8_lossy(&output.stdout);
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(
            output.status.success() && stdout.contains("1 passed"),
            "{stdout}\n{stderr}"
        );
        return;
    }

    let mut config = Config::default();
    config.api.pg_join_memory_bytes = 8192;
    default_start_args().apply_to_config(&mut config).unwrap();
    assert_eq!(config.api.pg_join_memory_bytes, 8192);
    for (flags, expected) in [(&[][..], 3333), (&["--pg-join-memory-bytes", "0"][..], 0)] {
        let Command::Start(args) = Cli::try_parse_from(
            ["defradb", "start"]
                .into_iter()
                .chain(flags.iter().copied()),
        )
        .unwrap()
        .command
        else {
            panic!("expected start");
        };
        args.apply_to_config(&mut config).unwrap();
        assert_eq!(config.api.pg_join_memory_bytes, expected);
    }
}

#[test]
fn test_apply_to_config_valid_store_succeeds() {
    let mut config = Config::default();
    let mut args = default_start_args();
    args.store = Some("memory".to_string());

    let result = args.apply_to_config(&mut config);
    assert!(result.is_ok());
    assert_eq!(config.datastore.store, DatastoreType::Memory);
}

#[test]
fn zero_block_sync_timeout_uses_the_default() {
    let mut config = Config::default();
    let mut args = default_start_args();
    args.p2p_block_sync_timeout = Some(0);

    args.apply_to_config(&mut config).unwrap();

    assert_eq!(
        config.net.p2p_block_sync_timeout,
        defra_pinc::PincEndpointConfig::DEFAULT_BLOCK_SYNC_TIMEOUT.as_secs()
    );
}

#[test]
fn zero_block_sync_timeout_flag_uses_the_default() {
    let Command::Start(args) =
        Cli::try_parse_from(["defra", "start", "--p2p-block-sync-timeout", "0"])
            .unwrap()
            .command
    else {
        panic!("expected start command");
    };
    let mut config = Config::default();

    args.apply_to_config(&mut config).unwrap();

    assert_eq!(
        config.net.p2p_block_sync_timeout,
        defra_pinc::PincEndpointConfig::DEFAULT_BLOCK_SYNC_TIMEOUT.as_secs()
    );
}

#[test]
fn test_apply_to_config_rejects_zero_transaction_cleanup_interval_when_enabled() {
    let mut config = Config::default();
    let mut args = default_start_args();
    args.transaction_idle_timeout = Some(600);
    args.transaction_cleanup_interval = Some(0);

    let result = args.apply_to_config(&mut config);
    assert!(
        matches!(result, Err(Error::InvalidConfig(message)) if message.contains("transaction_cleanup_interval"))
    );
}

/// A file's merge depth of 0 is judged after the flags, so a flag can fix it.
#[test]
fn test_apply_to_config_overrides_a_zero_max_merge_depth() {
    let mut config = Config::default();
    config.datastore.max_merge_depth = 0;
    let mut args = default_start_args();
    args.max_merge_depth = Some(1);
    args.apply_to_config(&mut config)
        .expect("an override of 1 must be accepted");
    assert_eq!(config.datastore.max_merge_depth, 1);

    let mut config = Config::default();
    let mut args = default_start_args();
    args.max_merge_depth = Some(0);
    let result = args.apply_to_config(&mut config);
    assert!(
        matches!(result, Err(Error::InvalidConfig(ref message)) if message.contains("max merge depth must be at least 1")),
        "{result:?}"
    );
}

/// `--store` naming a removed backend is refused rather than quietly resolving
/// to regolith. Such a flag comes from a setup written against a version whose
/// on-disk format this binary cannot read, so accepting it and opening the
/// directory anyway is worse than saying no.
#[test]
fn test_apply_to_config_removed_store_is_refused() {
    for name in ["redb", "lark", "rocksdb", "fjall"] {
        let mut config = Config::default();
        config.datastore.store = DatastoreType::Memory;
        let mut args = default_start_args();
        args.store = Some(name.to_string());

        assert!(
            args.apply_to_config(&mut config).is_err(),
            "--store {name} must be refused"
        );
        assert_eq!(
            config.datastore.store,
            DatastoreType::Memory,
            "a refused --store must not have changed the config"
        );
    }
}

/// `--pinc-hub-ca` is resolved against `rootdir` at the point it is applied:
/// `Config::load` resolved the file's paths already, and the flag arrives
/// after, so without this a relative flag reaches pinc relative to the
/// process's working directory instead.
#[test]
fn test_a_relative_hub_ca_flag_resolves_against_the_rootdir() {
    let mut config = Config {
        rootdir: "/srv/node".into(),
        ..Config::default()
    };
    let mut args = default_start_args();
    args.pinc_hub_ca = Some("certs/hub.pem".into());
    args.apply_to_config(&mut config).expect("the flag applies");
    assert_eq!(
        config.net.pinc_hub_ca,
        Some("/srv/node/certs/hub.pem".into()),
        "a relative `--pinc-hub-ca` must read the file the config file's own relative paths name, not one in the working directory"
    );
}

#[test]
fn test_apply_to_config_all_flags() {
    let mut config = Config::default();
    let args = StartArgs {
        profile: false,
        peers: Some(vec!["peer1".to_string(), "peer2".to_string()]),
        pinc_bind_addr: Some(std::net::IpAddr::from([127, 0, 0, 1])),
        pinc_bind_port: Some(4001),
        pinc_public_addrs: Some(vec!["203.0.113.9:4001".parse().unwrap()]),
        pinc_hubs: Some(vec!["hub1".to_string()]),
        pinc_hub_ca: Some(std::path::PathBuf::from("/path/to/hub-ca.pem")),
        pinc_allowed_peers: Some(vec!["peer1".to_string()]),
        pinc_max_connections: Some(8),
        p2p_block_sync_timeout: Some(12),
        max_txn_retries: Some(10),
        store: Some("regolith".to_string()),
        store_profile: Some("embedded".to_string()),
        valuelogfilesize: Some(2 << 30),
        store_memory_budget: Some(64 * 1024 * 1024),
        store_block_cache_size: Some(8 * 1024 * 1024),
        store_write_buffer_size: Some(2 * 1024 * 1024),
        vector_memory_budget: Some(1 << 20),
        compact_idle_secs: Some(30),
        compact_on_close_secs: Some(5),
        no_p2p: Some(true),
        allowed_origins: Some(vec!["http://localhost:3000".to_string()]),
        pubkeypath: Some("/path/to/pub.key".to_string()),
        privkeypath: Some("/path/to/priv.key".to_string()),
        no_encryption: Some(true),
        at_rest_encryption: Some(true),
        no_signing: Some(true),
        default_key_type: Some("ed25519".to_string()),
        no_searchable_encryption: Some(true),
        identity: None, // identity is handled in Node::new, not apply_to_config
        node_acp_owner: Some(
            "did:key:z6MkhaXgBZDvotDkL5257faiztiGiC2QtKLGpbnnEGta2doK".to_string(),
        ),
        replicator_retry_intervals: Some(vec![10, 20, 30]),
        durability: Some("eventual".to_string()),
        #[cfg(feature = "orbis")]
        signer_type: None,
        #[cfg(feature = "orbis")]
        signer_orbis_endpoint: None,
        #[cfg(feature = "orbis")]
        signer_orbis_derivation_id: None,
        #[cfg(feature = "orbis")]
        signer_orbis_public_key: None,
        #[cfg(feature = "orbis")]
        signer_orbis_identity: None,
        max_body_size: Some(1024),
        max_schema_size: Some(2048),
        max_backup_size: Some(4096),
        request_timeout: Some(120),
        commit_timeout_ms: Some(45),
        max_concurrent_requests: Some(500),
        p2p_rate_limit_burst: Some(32),
        p2p_rate_limit_rate: Some(4.5),
        p2p_max_doc_sync_request_doc_ids: Some(64),
        p2p_max_pending_dags: Some(7),
        p2p_max_concurrent_dag_fetches: Some(2),
        p2p_max_active_car_serves: Some(3),
        p2p_max_active_completions: Some(8),
        p2p_pending_dag_ttl_secs: Some(20),
        p2p_rebroadcast_on_merge: Some(true),
        p2p_push_queue_capacity: Some(48),
        p2p_push_queue_byte_capacity: Some(4096),
        p2p_max_active_pushes_per_peer: Some(3),
        max_merge_depth: Some(2048),
        query_timeout: Some(45),
        no_compiled_queries: Some(true),
        no_compiled_query_sharing: Some(true),
        compiled_query_cache_bytes: Some(32 * 1024 * 1024),
        transaction_idle_timeout: Some(900),
        transaction_cleanup_interval: Some(30),
        query_max_depth: Some(12),
        query_max_width: Some(64),
        query_max_filter_depth: Some(24),
        query_max_fragment_nesting: Some(48),
        query_max_join_rows: Some(5000),
        query_max_blob_response_bytes: Some(4096),
        #[cfg(feature = "postgres")]
        pg_address: Some("127.0.0.1:5433".to_string()),
        #[cfg(feature = "postgres")]
        pg_require_tls: Some(true),
        #[cfg(feature = "postgres")]
        pg_join_memory_bytes: Some(4096),
        acp_request_timeout: Some(10),
        acp_receipt_timeout: Some(90),
        embedding_url: Some("http://localhost:11434/v1".to_string()),
        embedding_model: Some("nomic-embed-text".to_string()),
        embedding_api_key_env: Some("CUSTOM_EMBEDDING_KEY".to_string()),
    };

    let result = args.apply_to_config(&mut config);
    assert!(result.is_ok());

    assert_eq!(config.net.p2p_rate_limit_burst, 32);
    assert_eq!(config.net.p2p_rate_limit_rate, 4.5);
    assert_eq!(config.net.p2p_block_sync_timeout, 12);
    assert_eq!(config.net.p2p_max_doc_sync_request_doc_ids, 64);
    assert_eq!(config.net.p2p_max_pending_dags, 7);
    assert_eq!(config.net.p2p_max_concurrent_dag_fetches, 2);
    assert_eq!(config.net.p2p_max_active_car_serves, 3);
    assert_eq!(config.net.p2p_max_active_completions, 8);
    assert_eq!(config.net.p2p_pending_dag_ttl_secs, 20);
    assert!(config.net.p2p_rebroadcast_on_merge);
    assert_eq!(config.net.p2p_push_queue_capacity, 48);
    assert_eq!(config.net.p2p_push_queue_byte_capacity, 4096);
    assert_eq!(config.net.p2p_max_active_pushes_per_peer, 3);
    assert_eq!(config.datastore.max_merge_depth, 2048);
    assert_eq!(config.api.max_body_size, 1024);
    assert_eq!(config.api.max_schema_size, 2048);
    assert_eq!(config.api.max_backup_size, 4096);
    assert_eq!(config.api.request_timeout, 120);
    assert_eq!(config.api.commit_timeout_ms, 45);
    assert_eq!(config.api.max_concurrent_requests, 500);
    assert_eq!(config.net.peers, vec!["peer1", "peer2"]);
    assert_eq!(config.datastore.max_txn_retries, 10);
    assert_eq!(config.datastore.store, DatastoreType::Regolith);
    assert_eq!(
        config.datastore.store_profile,
        cli::config::StoreProfile::Embedded
    );
    assert_eq!(config.datastore.valuelogfilesize, Some(2 << 30));
    assert_eq!(config.datastore.memory_budget, Some(64 * 1024 * 1024));
    assert_eq!(config.datastore.block_cache_size, Some(8 * 1024 * 1024));
    assert_eq!(config.datastore.write_buffer_size, Some(2 * 1024 * 1024));
    assert_eq!(config.datastore.vector_memory_budget, 1 << 20);
    assert_eq!(config.datastore.compact_idle_secs, 30);
    assert_eq!(config.datastore.compact_on_close_secs, 5);
    assert_eq!(config.datastore.durability, DurabilityMode::Eventual);
    assert_eq!(
        config.net.pinc_bind_addr,
        Some(std::net::IpAddr::from([127, 0, 0, 1]))
    );
    assert_eq!(config.net.pinc_bind_port, Some(4001));
    assert_eq!(
        config.net.pinc_public_addrs,
        vec!["203.0.113.9:4001".parse::<std::net::SocketAddr>().unwrap()]
    );
    assert_eq!(config.net.pinc_hubs, vec!["hub1"]);
    assert_eq!(
        config.net.pinc_hub_ca,
        Some(std::path::PathBuf::from("/path/to/hub-ca.pem"))
    );
    assert_eq!(config.net.pinc_allowed_peers, vec!["peer1"]);
    assert_eq!(config.net.pinc_max_connections, 8);
    assert!(config.net.p2p_disabled);
    assert_eq!(config.api.allowed_origins, vec!["http://localhost:3000"]);
    assert_eq!(config.api.pubkey_path, "/path/to/pub.key");
    assert_eq!(config.api.privkey_path, "/path/to/priv.key");
    assert!(config.datastore.no_encryption);
    assert!(config.datastore.no_signing);
    assert_eq!(config.datastore.default_key_type, "ed25519");
    assert!(config.datastore.no_searchable_encryption);
    assert!(config.datastore.at_rest_encryption);
    assert_eq!(config.replicator_retry_intervals, vec![10, 20, 30]);
    assert_eq!(config.api.query_timeout, 45);
    assert!(!config.api.compiled_queries);
    assert!(!config.api.compiled_query_sharing);
    assert_eq!(config.api.compiled_query_cache_bytes, 32 * 1024 * 1024);
    assert_eq!(config.api.transaction_idle_timeout, 900);
    assert_eq!(config.api.transaction_cleanup_interval, 30);
    assert_eq!(config.api.query_max_depth, 12);
    assert_eq!(config.api.query_max_width, 64);
    assert_eq!(config.api.query_max_filter_depth, 24);
    assert_eq!(config.api.query_max_fragment_nesting, 48);
    assert_eq!(config.api.query_max_join_rows, 5000);
    assert_eq!(config.api.query_max_blob_response_bytes, 4096);
    #[cfg(feature = "postgres")]
    assert_eq!(config.api.pg_address, "127.0.0.1:5433");
    #[cfg(feature = "postgres")]
    assert_eq!(config.api.pg_join_memory_bytes, 4096);
    assert_eq!(config.acp.request_timeout, 10);
    assert_eq!(config.acp.receipt_timeout, 90);
    assert_eq!(
        config.acp.node_owner.as_deref(),
        Some("did:key:z6MkhaXgBZDvotDkL5257faiztiGiC2QtKLGpbnnEGta2doK")
    );
    assert_eq!(config.embedding.url, "http://localhost:11434/v1");
    assert_eq!(config.embedding.model, "nomic-embed-text");
    assert_eq!(config.embedding.api_key_env, "CUSTOM_EMBEDDING_KEY");

    let Command::Start(start) = Cli::try_parse_from([
        "defra",
        "start",
        "--workers=3",
        "--worker-placement=pack",
        "--worker-smt=all",
        "--worker-memory-policy=off",
        "--worker-memory-lock=current",
        "--worker-priority=nice:5",
        "--worker-inbox-items=128",
        "--worker-inbox-bytes=1048576",
        "--worker-idle-spin-us=15",
        "--worker-stuck-after-ms=25",
        "--worker-shutdown-deadline-secs=40",
        "--worker-blocking-threads=4",
    ])
    .unwrap()
    .command
    else {
        panic!("expected start command");
    };
    let mut config = Config::default();
    start.apply_to_config(&mut config).unwrap();
    let pool = config.workers.pool_config().unwrap();
    assert_eq!(pool.workers, workers::Workers::Count(3));
    assert_eq!(pool.placement, workers::Placement::Pack);
    assert_eq!(pool.smt, workers::Smt::All);
    assert_eq!(pool.memory_policy, workers::MemoryPolicy::Off);
    assert_eq!(
        pool.memory_lock,
        workers::MemoryLock::Lock {
            future: false,
            on_fault: false,
            footprint: None,
        }
    );
    assert_eq!(pool.priorities.workers, workers::Priority::Nice(5));
    assert_eq!(pool.inbox_items, 128);
    assert_eq!(pool.inbox_bytes, 1 << 20);
    assert_eq!(pool.idle_spin, Duration::from_micros(15));
    assert_eq!(pool.stuck_after, Duration::from_millis(25));
    assert_eq!(pool.shutdown_deadline, Duration::from_secs(40));
    assert_eq!(pool.blocking_threads, 4);
}

/// An explicit `false` (flag `=false` or the environment variable) overrides
/// a `true` from the config file; an absent flag leaves the config alone.
#[test]
fn test_rebroadcast_flag_precedence() {
    let mut config = Config::default();
    config.net.p2p_rebroadcast_on_merge = true;
    let mut args = default_start_args();
    args.p2p_rebroadcast_on_merge = Some(false);
    args.apply_to_config(&mut config).unwrap();
    assert!(!config.net.p2p_rebroadcast_on_merge);

    let mut config = Config::default();
    config.net.p2p_rebroadcast_on_merge = true;
    let args = default_start_args();
    args.apply_to_config(&mut config).unwrap();
    assert!(config.net.p2p_rebroadcast_on_merge);
}

/// The Orbis ring authenticates a signing request with an EdDSA bearer token,
/// while a node whose document ACP is Vera/Vera must keep a secp256k1
/// identity to sign chain transactions. `--signer-orbis-identity` is what lets
/// one node hold both, and it falls back to `--identity` when unset.
#[cfg(feature = "orbis")]
#[test]
fn orbis_service_identity_is_separate_from_the_node_identity() {
    const SECP256K1_KEY: &str = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";
    // RFC 8032 test vector 1: seed followed by its public key.
    const ED25519_KEY: &str = concat!(
        "9d61b19deffd5a60ba844af492ec2cc44449c5697b326919703bac031cae7f60",
        "d75a980182b10ab7d54bfed3c964073a0ee172f3daa62325af021a68f707511a"
    );

    let Command::Start(args) = Cli::try_parse_from([
        "defra",
        "start",
        "--identity",
        SECP256K1_KEY,
        "--signer-orbis-identity",
        ED25519_KEY,
    ])
    .unwrap()
    .command
    else {
        panic!("expected start command");
    };

    let node = args
        .parse_user_identity()
        .expect("node identity parses")
        .expect("node identity is set");
    let service = args
        .parse_orbis_service_identity()
        .expect("service identity parses")
        .expect("service identity is set");

    assert_eq!(node.key_type(), crypto::KeyType::Secp256k1);
    assert_eq!(service.key_type(), crypto::KeyType::Ed25519);
    assert_ne!(
        node.did().expect("node did"),
        service.did().expect("service did"),
        "the two roles must not collapse onto one DID"
    );
}

#[cfg(feature = "orbis")]
#[test]
fn orbis_service_identity_is_absent_without_the_flag() {
    let args = default_start_args();
    assert!(args
        .parse_orbis_service_identity()
        .expect("an absent flag is not an error")
        .is_none());
}

// Each group is asserted above to change Config and names the runtime boundary
// that consumes those fields. A new flag must be assigned to a real consumer.
const STORAGE_START_FLAGS: &[&str] = &[
    "max-txn-retries",
    "store",
    "store-profile",
    "valuelogfilesize",
    "store-memory-budget",
    "store-block-cache-size",
    "store-write-buffer-size",
    "vector-memory-budget",
    "compact-idle-secs",
    "compact-on-close-secs",
    "no-encryption",
    "default-key-type",
    "no-searchable-encryption",
    "at-rest-encryption",
    "durability",
    "max-merge-depth",
];

// Consumed by start/p2p.rs and start/server_p2p/ pinc peer construction.
const P2P_START_FLAGS: &[&str] = &[
    "peers",
    "pinc-bind-addr",
    "pinc-bind-port",
    "pinc-public-addrs",
    "pinc-hubs",
    "pinc-hub-ca",
    "pinc-allowed-peers",
    "pinc-max-connections",
    "p2p-block-sync-timeout",
    "no-p2p",
    "replicator-retry-intervals",
    "p2p-rate-limit-burst",
    "p2p-rate-limit-rate",
    "p2p-max-doc-sync-request-doc-ids",
    "p2p-max-pending-dags",
    "p2p-max-concurrent-dag-fetches",
    "p2p-max-active-car-serves",
    "p2p-max-active-completions",
    "p2p-pending-dag-ttl-secs",
    "p2p-rebroadcast-on-merge",
    "p2p-push-queue-capacity",
    "p2p-push-queue-byte-capacity",
    "p2p-max-active-pushes-per-peer",
];

// Consumed by start/server_http.rs; limit and signing behavior is asserted in
// defra_http::server_tests.
const HTTP_START_FLAGS: &[&str] = &[
    "allowed-origins",
    "pubkeypath",
    "privkeypath",
    "no-signing",
    "max-body-size",
    "max-schema-size",
    "max-backup-size",
    "request-timeout",
    "commit-timeout-ms",
    "max-concurrent-requests",
    "transaction-idle-timeout",
    "transaction-cleanup-interval",
    #[cfg(feature = "postgres")]
    "pg-address",
    #[cfg(feature = "postgres")]
    "pg-require-tls",
    #[cfg(feature = "postgres")]
    "pg-join-memory-bytes",
];

// Consumed by start/server_query.rs and the HTTP query limits.
const QUERY_START_FLAGS: &[&str] = &[
    "query-timeout",
    "query-max-depth",
    "query-max-width",
    "query-max-filter-depth",
    "query-max-fragment-nesting",
    "query-max-join-rows",
    "no-compiled-queries",
    "no-compiled-query-sharing",
    "compiled-query-cache-bytes",
    "query-max-blob-response-bytes",
];

// Consumed by start/server_acp.rs provider construction.
const ACP_START_FLAGS: &[&str] = &[
    "acp-request-timeout",
    "acp-receipt-timeout",
    "node-acp-owner",
];

// Consumed by start/server.rs when constructing DbOptions.
const EMBEDDING_START_FLAGS: &[&str] =
    &["embedding-url", "embedding-model", "embedding-api-key-env"];

// Consumed by start/node.rs when starting the storage worker pool.
const WORKER_START_FLAGS: &[&str] = &[
    "workers",
    "worker-placement",
    "worker-smt",
    "worker-memory-policy",
    "worker-memory-lock",
    "worker-priority",
    "worker-inbox-items",
    "worker-inbox-bytes",
    "worker-idle-spin-us",
    "worker-stuck-after-ms",
    "worker-shutdown-deadline-secs",
    "worker-blocking-threads",
];

const CONFIG_BACKED_START_FLAG_GROUPS: &[&[&str]] = &[
    STORAGE_START_FLAGS,
    P2P_START_FLAGS,
    HTTP_START_FLAGS,
    QUERY_START_FLAGS,
    ACP_START_FLAGS,
    EMBEDDING_START_FLAGS,
    WORKER_START_FLAGS,
];

const DIRECT_START_FLAGS: &[(&str, LocalCallback)] = &[
    ("identity", identity_flag_selects_signing_key),
    #[cfg(feature = "orbis")]
    (
        "signer-orbis-identity",
        orbis_service_identity_is_separate_from_the_node_identity,
    ),
];

// `profile` is checked against the private binary entry point in main_tests.rs.
const BINARY_TESTED_START_FLAGS: &[&str] = &["profile"];

// These need a live Orbis ring to verify registered derivation signing.
// Inventory membership is not runtime enforcement coverage for these flags.
#[cfg(feature = "orbis")]
const RUNTIME_EXEMPT_START_FLAGS: &[&str] = &[
    "signer-type",
    "signer-orbis-endpoint",
    "signer-orbis-derivation-id",
    "signer-orbis-public-key",
];
#[cfg(not(feature = "orbis"))]
const RUNTIME_EXEMPT_START_FLAGS: &[&str] = &[];

fn identity_flag_selects_signing_key() {
    for byte in [1u8, 2] {
        let key = hex::encode([byte; 32]);
        let Command::Start(args) = Cli::try_parse_from(["defra", "start", "--identity", &key])
            .unwrap()
            .command
        else {
            panic!("expected start command");
        };
        let identity = args.parse_user_identity().unwrap().unwrap();
        assert_eq!(identity.private_key_bytes(), [byte; 32]);
    }
    let Command::Start(args) = Cli::try_parse_from(["defra", "start", "--identity", "not-hex"])
        .unwrap()
        .command
    else {
        panic!("expected start command");
    };
    assert!(args.parse_user_identity().is_err());
}

#[cfg(feature = "postgres")]
#[test]
fn pg_require_tls_flag_accepts_bare_and_optional_value() {
    for (flag, expected) in [
        ("--pg-require-tls", Some(true)),
        ("--pg-require-tls=false", Some(false)),
    ] {
        let Command::Start(args) = Cli::try_parse_from(["defra", "start", flag])
            .unwrap()
            .command
        else {
            panic!("expected start command");
        };
        assert_eq!(args.pg_require_tls, expected, "{flag}");
    }
}

#[test]
fn every_start_flag_has_a_check_or_explicit_runtime_exemption() {
    // Include all flattened start arguments without inheriting global CLI options.
    let mut command = StartCommand::augment_args(clap::Command::new("start"));
    command.build();
    let actual: BTreeSet<_> = command
        .get_arguments()
        .filter_map(|arg| arg.get_long())
        .filter(|name| *name != "help")
        .collect();
    assert!(actual.contains("workers"));
    assert!(actual.contains("worker-blocking-threads"));

    let classified: BTreeSet<_> = CONFIG_BACKED_START_FLAG_GROUPS
        .iter()
        .flat_map(|flags| flags.iter().copied())
        .chain(DIRECT_START_FLAGS.iter().map(|(name, _)| *name))
        .chain(BINARY_TESTED_START_FLAGS.iter().copied())
        .chain(RUNTIME_EXEMPT_START_FLAGS.iter().copied())
        .collect();
    let classified_count = CONFIG_BACKED_START_FLAG_GROUPS
        .iter()
        .map(|flags| flags.len())
        .sum::<usize>()
        + DIRECT_START_FLAGS.len()
        + BINARY_TESTED_START_FLAGS.len()
        + RUNTIME_EXEMPT_START_FLAGS.len();

    assert_eq!(
        classified.len(),
        classified_count,
        "start flag enforcement inventory contains a duplicate"
    );
    for (_, check) in DIRECT_START_FLAGS {
        check();
    }
    assert_eq!(
        actual, classified,
        "classify every start flag by its assertion or explicit runtime exemption"
    );
}

type LocalCallback = fn();

/// The setting is read from `config.yaml` and from the flag, which wins.
#[test]
fn the_completion_capacity_is_read_from_the_file_and_the_flag() {
    let root = tempfile::tempdir().unwrap();
    std::fs::write(
        root.path().join("config.yaml"),
        "net:\n  p2p_max_active_completions: 7\n",
    )
    .unwrap();
    let rootdir = root.path().to_str().unwrap();
    let flag = ["--p2p-max-active-completions", "5"];
    for (flags, expected) in [(&flag[..0], 7), (&flag[..], 5)] {
        let args = ["defradb", "--rootdir", rootdir, "start"];
        let cli = Cli::try_parse_from(args.iter().chain(flags)).unwrap();
        let mut config = Config::load(&cli).unwrap();
        let Command::Start(start) = &cli.command else {
            panic!("expected start command");
        };
        start.apply_to_config(&mut config).unwrap();
        assert_eq!(config.net.p2p_max_active_completions, expected);
    }
}

/// `defradb start --pinc-max-connections <n>` with `n` outside 1 to 65536
/// exits before the node starts, with the config check's words, and writes
/// nothing under its rootdir: the flag is checked once applied, as
/// `net.pinc_max_connections` is when the config file is read.
#[test]
#[mantra_macros::req_test("defra.cli.pinc.max_connections")]
fn start_refuses_a_connection_limit_flag_pinc_cannot_run() {
    use std::io::Read as _;
    for limit in ["0", "65537"] {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("node");
        let mut child = std::process::Command::new(env!("CARGO_BIN_EXE_defradb"))
            .arg("--rootdir")
            .arg(&root)
            .args(["--url", "127.0.0.1:0", "start", "--store", "memory"])
            .args(["--no-keyring", "--pinc-max-connections", limit])
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::piped())
            .spawn()
            .expect("run defradb start");
        // The process's stderr closes when it exits: read it to the end on
        // a thread, and stop the node if it is still running at the deadline.
        let mut stderr = child.stderr.take().expect("piped stderr");
        let (tell, told) = kovan_channel::bounded(1);
        std::thread::spawn(move || {
            let mut text = String::new();
            let _ = stderr.read_to_string(&mut text);
            tell.send(text);
        });
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(60);
        let printed = match told.recv_deadline(deadline) {
            kovan_channel::RecvDeadline::Msg(printed) => printed,
            _ => {
                let _ = child.kill();
                panic!("defradb start --pinc-max-connections {limit} kept running");
            }
        };
        let status = child.wait().expect("reap defradb start");
        assert!(
            !status.success(),
            "--pinc-max-connections {limit} started: {printed}"
        );
        let refused = format!(
            "invalid config: the pinc connection limit must be between 1 and 65536, not {limit}"
        );
        assert!(printed.contains(&refused), "{printed}");
        assert!(!root.exists(), "a refused start wrote its rootdir");
    }
}

#[test]
#[mantra_macros::req_test("defra.cli.pinc.block_sync_timeout")]
fn zero_block_sync_timeout_from_environment_uses_the_default() {
    // Parse in a child so parallel tests never see this environment override.
    if std::env::var_os("DEFRA_TEST_TIMEOUT_CHILD").is_none() {
        let status = std::process::Command::new(std::env::current_exe().unwrap())
            .arg("--exact")
            .arg(std::thread::current().name().expect("named test thread"))
            .env("DEFRA_TEST_TIMEOUT_CHILD", "1")
            .env("DEFRA_P2P_BLOCK_SYNC_TIMEOUT", "0")
            .status()
            .unwrap();
        assert!(status.success());
        return;
    }
    let Command::Start(args) = Cli::try_parse_from(["defra", "start"]).unwrap().command else {
        panic!("expected start command");
    };
    assert_eq!(args.p2p_block_sync_timeout, Some(0));
    let mut config = Config::default();
    args.apply_to_config(&mut config).unwrap();
    assert_eq!(
        config.net.p2p_block_sync_timeout,
        defra_pinc::PincEndpointConfig::DEFAULT_BLOCK_SYNC_TIMEOUT.as_secs()
    );
}
