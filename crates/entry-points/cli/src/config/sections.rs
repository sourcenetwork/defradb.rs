//! Configuration section structs

use std::net::SocketAddr;

use db::{DEFAULT_TRANSACTION_CLEANUP_INTERVAL, DEFAULT_TRANSACTION_IDLE_TIMEOUT};
use serde::{Deserialize, Serialize};

use query::{
    DEFAULT_MAX_FILTER_DEPTH, DEFAULT_MAX_FRAGMENT_NESTING, DEFAULT_MAX_JOIN_ROWS,
    DEFAULT_MAX_QUERY_DEPTH, DEFAULT_MAX_QUERY_WIDTH,
};
use storage::backends::DurabilityMode;

use super::types::{
    AcpDocumentType, DatastoreType, KeyringBackend, LogFormat, LogLevel, LogOutput, StoreProfile,
};
use defra_p2p_adapter::rpc::RpcLimits;

use crate::error::{Error, Result};

/// Logging configuration
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct LogConfig {
    pub level: LogLevel,
    pub output: LogOutput,
    pub format: LogFormat,
    pub stacktrace: bool,
    pub source: bool,
    pub color_disabled: bool,
    #[serde(default)]
    pub overrides: String,
}

impl Default for LogConfig {
    fn default() -> Self {
        Self {
            level: LogLevel::Info,
            output: LogOutput::Stderr,
            format: LogFormat::Text,
            stacktrace: false,
            source: false,
            color_disabled: false,
            overrides: String::new(),
        }
    }
}

/// API configuration
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct ApiConfig {
    pub address: String,
    #[serde(default)]
    pub allowed_origins: Vec<String>,
    #[serde(default)]
    pub pubkey_path: String,
    #[serde(default)]
    pub privkey_path: String,
    /// Max request body size in bytes (0 = unlimited). Default: 0 (no limit).
    #[serde(default)]
    pub max_body_size: u64,
    /// Max schema request body size in bytes (0 = unlimited). Default: 0 (no limit).
    #[serde(default)]
    pub max_schema_size: u64,
    /// Max bytes a backup import may upload over HTTP, counted as it streams
    /// (0 = unlimited). Default: 0.
    #[serde(default)]
    pub max_backup_size: u64,
    /// Request timeout in seconds (0 = no timeout). Default: 300 (5 minutes).
    /// A backup import's upload is refused when it sends nothing for this long.
    #[serde(default = "default_request_timeout")]
    pub request_timeout: u64,
    /// Bound on waiting for a transaction commit in milliseconds (0 = no
    /// bound). Default: 0.
    #[serde(default = "default_commit_timeout_ms")]
    pub commit_timeout_ms: u64,
    /// Max concurrent requests (0 = unlimited). Default: 1000.
    #[serde(default = "default_max_concurrent")]
    pub max_concurrent_requests: usize,
    /// Bound on each step of a GraphQL request, mutations included: preparing
    /// it, and each attempt at running it. In seconds (0 = no timeout).
    /// Default: 30.
    #[serde(default = "default_query_timeout")]
    pub query_timeout: u64,
    /// Max idle age for explicit HTTP transactions in seconds (0 = disabled). Default: 600.
    #[serde(default = "default_transaction_idle_timeout")]
    pub transaction_idle_timeout: u64,
    /// Interval between explicit HTTP transaction cleanup sweeps in seconds. Default: 60.
    #[serde(default = "default_transaction_cleanup_interval")]
    pub transaction_cleanup_interval: u64,
    /// Max GraphQL selection nesting depth (0 = unlimited). Default: 20.
    #[serde(default = "default_query_max_depth")]
    pub query_max_depth: usize,
    /// Max fields at any GraphQL selection level (0 = unlimited). Default: 100.
    #[serde(default = "default_query_max_width")]
    pub query_max_width: usize,
    /// Max recursive filter nesting depth (0 = unlimited). Default: 50.
    #[serde(default = "default_query_max_filter_depth")]
    pub query_max_filter_depth: usize,
    /// Max fragments one spread chain nests, from 1 to what a query thread's
    /// stack holds (checked at startup). Default: 32.
    #[serde(default = "default_query_max_fragment_nesting")]
    pub query_max_fragment_nesting: usize,
    /// Max target documents one general join (`_join`) indexes before its
    /// query is refused (0 = unlimited). Default: 1000000.
    #[serde(default = "default_query_max_join_rows")]
    pub query_max_join_rows: usize,
    /// Cache the built introspection schema for the committed collection
    /// set, instead of rebuilding it per query. Default: true.
    #[serde(default = "default_introspection_cache")]
    pub introspection_cache: bool,
    /// Compile the queries the node runs and keep the compiled form. Default: true.
    #[serde(default = "default_compiled_queries")]
    pub compiled_queries: bool,
    /// Tell peers the query shapes this node compiled and prepare the ones they tell. It takes
    /// effect with P2P and compiled queries on. Default: true.
    #[serde(default = "default_compiled_query_sharing")]
    pub compiled_query_sharing: bool,
    /// On-disk limit of the compiled queries in bytes. Default: 536870912 (512 MiB).
    #[serde(default = "default_compiled_query_cache_bytes")]
    pub compiled_query_cache_bytes: u64,
    /// Postgres wire protocol address (empty = disabled). Default: "" (disabled).
    #[cfg(feature = "postgres")]
    #[serde(default)]
    pub pg_address: String,
    /// Refuse plaintext clients on the Postgres wire endpoint. Requires TLS.
    #[cfg(feature = "postgres")]
    #[serde(default)]
    pub pg_require_tls: bool,
    /// Working memory per Postgres join, in bytes. Default: 64 MiB.
    /// Zero refuses any join that needs working memory; it is not unlimited.
    #[cfg(feature = "postgres")]
    pub pg_join_memory_bytes: usize,
}

fn default_request_timeout() -> u64 {
    300
}

fn default_commit_timeout_ms() -> u64 {
    defra_http::DEFAULT_COMMIT_TIMEOUT_MS
}

fn default_max_concurrent() -> usize {
    1000
}

fn default_query_timeout() -> u64 {
    30
}

fn default_transaction_idle_timeout() -> u64 {
    DEFAULT_TRANSACTION_IDLE_TIMEOUT.as_secs()
}

fn default_transaction_cleanup_interval() -> u64 {
    DEFAULT_TRANSACTION_CLEANUP_INTERVAL.as_secs()
}

fn default_query_max_depth() -> usize {
    DEFAULT_MAX_QUERY_DEPTH
}

fn default_query_max_width() -> usize {
    DEFAULT_MAX_QUERY_WIDTH
}

fn default_query_max_filter_depth() -> usize {
    DEFAULT_MAX_FILTER_DEPTH
}

fn default_query_max_fragment_nesting() -> usize {
    DEFAULT_MAX_FRAGMENT_NESTING
}

fn default_query_max_join_rows() -> usize {
    DEFAULT_MAX_JOIN_ROWS
}

fn default_introspection_cache() -> bool {
    true
}

fn default_compiled_queries() -> bool {
    true
}

fn default_compiled_query_sharing() -> bool {
    true
}

fn default_compiled_query_cache_bytes() -> u64 {
    db::compiled_queries::DEFAULT_CACHE_BYTES
}

impl Default for ApiConfig {
    fn default() -> Self {
        Self {
            address: "127.0.0.1:9181".to_string(),
            allowed_origins: Vec::new(),
            pubkey_path: String::new(),
            privkey_path: String::new(),
            max_body_size: 0,
            max_schema_size: 0,
            max_backup_size: 0,
            request_timeout: default_request_timeout(),
            commit_timeout_ms: default_commit_timeout_ms(),
            max_concurrent_requests: default_max_concurrent(),
            query_timeout: default_query_timeout(),
            transaction_idle_timeout: default_transaction_idle_timeout(),
            transaction_cleanup_interval: default_transaction_cleanup_interval(),
            query_max_depth: default_query_max_depth(),
            query_max_width: default_query_max_width(),
            query_max_filter_depth: default_query_max_filter_depth(),
            query_max_fragment_nesting: default_query_max_fragment_nesting(),
            query_max_join_rows: default_query_max_join_rows(),
            introspection_cache: default_introspection_cache(),
            compiled_queries: default_compiled_queries(),
            compiled_query_sharing: default_compiled_query_sharing(),
            compiled_query_cache_bytes: default_compiled_query_cache_bytes(),
            #[cfg(feature = "postgres")]
            pg_address: String::new(),
            #[cfg(feature = "postgres")]
            pg_require_tls: false,
            #[cfg(feature = "postgres")]
            pg_join_memory_bytes: pg_compat::DEFAULT_JOIN_MEMORY_BYTES,
        }
    }
}

impl ApiConfig {
    /// Validate the API configuration
    pub fn validate(&self) -> Result<()> {
        self.address
            .parse::<SocketAddr>()
            .map_err(|e| Error::InvalidApiAddress(self.address.clone(), e.to_string()))?;

        let has_pub = !self.pubkey_path.is_empty();
        let has_priv = !self.privkey_path.is_empty();
        if has_pub != has_priv {
            return Err(Error::IncompleteTlsConfig);
        }

        query::QueryLimits {
            max_fragment_nesting: self.query_max_fragment_nesting,
            ..query::QueryLimits::default()
        }
        .check_fragment_nesting()
        .map_err(|e| Error::InvalidConfig(e.to_string()))?;

        if self.transaction_idle_timeout > 0 && self.transaction_cleanup_interval == 0 {
            return Err(Error::InvalidConfig(
                "api.transaction_cleanup_interval must be > 0 when transaction_idle_timeout is enabled"
                    .to_string(),
            ));
        }

        Ok(())
    }

    /// Refuse `pg_require_tls` without certificates. Run on the effective
    /// configuration, after start flags and certificate discovery, so a flag
    /// or the rootdir's `certs/` can satisfy a setting from `config.yaml`.
    #[cfg(feature = "postgres")]
    pub fn validate_pg_tls(&self) -> Result<()> {
        if self.pg_require_tls && !self.tls_enabled() {
            return Err(Error::InvalidConfig(
                "api.pg_require_tls requires api.pubkey_path and api.privkey_path".to_string(),
            ));
        }
        Ok(())
    }

    /// Check if TLS is enabled (both pubkey_path and privkey_path are configured)
    pub fn tls_enabled(&self) -> bool {
        !self.pubkey_path.is_empty() && !self.privkey_path.is_empty()
    }
}

/// Embedding configuration
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct EmbeddingConfig {
    #[serde(default)]
    pub url: String,
    #[serde(default)]
    pub model: String,
    #[serde(default = "default_embedding_api_key_env")]
    pub api_key_env: String,
}

fn default_embedding_api_key_env() -> String {
    "OPENAI_API_KEY".to_string()
}

impl Default for EmbeddingConfig {
    fn default() -> Self {
        Self {
            url: String::new(),
            model: String::new(),
            api_key_env: default_embedding_api_key_env(),
        }
    }
}

/// Datastore configuration
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct DatastoreConfig {
    pub store: DatastoreType,
    /// Store sizing profile when no explicit tuning replaces a value.
    pub store_profile: StoreProfile,
    pub path: String,
    /// The directory store backups go into (`defra.backup.store`), read from
    /// the root directory when relative, as `path` is.
    pub backup_path: String,
    pub max_txn_retries: u32,
    /// Datastore value log file size in bytes. Set only by `--valuelogfilesize`.
    ///
    /// `None` means unset: each backend keeps its own default. Deliberately not
    /// defaulted to Go's 1 GiB -- that is Badger's own default, so passing it
    /// through is a no-op in Go, whereas regolith defaults its
    /// compaction output target to 64 MiB and would be moved 16x by it.
    ///
    /// `skip` rather than `default`, because the old `u64` field carried that
    /// 1 GiB default and `create_if_missing` serialized it into every generated
    /// `config.yaml`. Deserializing it back would apply the 16x change to any
    /// node that had ever been started, so a persisted value must not be
    /// mistaken for an operator having asked for it. Skipping also stops the
    /// key being written again, so the ambiguity cannot recur.
    #[serde(skip)]
    pub valuelogfilesize: Option<u64>,
    /// Total bytes for the store's block cache and memtables.
    /// `None` keeps the selected profile's own sizing.
    pub memory_budget: Option<u64>,
    /// Block-cache size in bytes, applied after the profile and memory budget.
    pub block_cache_size: Option<u64>,
    /// One write buffer's size in bytes, applied after the profile and memory
    /// budget.
    pub write_buffer_size: Option<u64>,
    pub no_encryption: bool,
    pub no_searchable_encryption: bool,
    pub no_signing: bool,
    pub default_key_type: String,
    /// Durability mode for the storage backend.
    ///
    /// - `immediate` (default): fsync on every commit, safe against OS crashes
    /// - `eventual`: defer fsync to OS for higher write throughput
    #[serde(default)]
    pub durability: DurabilityMode,
    /// DAG traversal depth limit; longer document histories resume in bounded turns.
    #[serde(default = "default_max_merge_depth")]
    pub max_merge_depth: usize,
    /// Enable engine file encryption at rest for the storage backend.
    ///
    /// When enabled, all stored values are encrypted with AES-256-GCM keyed by
    /// the keyring `encryption-key` (generated on first use if absent). Keys
    /// remain plaintext to preserve prefix/range iteration. Default: false.
    /// Once enabled for a store, it must stay enabled: reading without the
    /// matching key fails loudly rather than returning garbage.
    #[serde(default)]
    pub at_rest_encryption: bool,
    /// Bytes vector indexes may keep in memory between searches, across every
    /// index on the node: DiskANN's resident codes and pending copies. This is
    /// a steady-state bound; a reload can briefly overlap generations while
    /// in-flight searches finish. What does not fit is read from storage, so
    /// searches slow down, mostly at the tail, but return the same results.
    /// Room is first-come. Default: 256 MiB.
    #[serde(default = "default_vector_memory_budget")]
    pub vector_memory_budget: u64,
}

fn default_vector_memory_budget() -> u64 {
    db::index::vector::budget::DEFAULT_VECTOR_MEMORY_BUDGET
}

fn default_max_merge_depth() -> usize {
    db::merge::DEFAULT_MAX_MERGE_DEPTH
}

impl Default for DatastoreConfig {
    fn default() -> Self {
        Self {
            store: DatastoreType::Regolith,
            store_profile: StoreProfile::Server,
            path: "data".to_string(),
            backup_path: "backups".to_string(),
            max_txn_retries: 5,
            valuelogfilesize: None,
            memory_budget: None,
            block_cache_size: None,
            write_buffer_size: None,
            no_encryption: false,
            no_searchable_encryption: false,
            no_signing: false,
            default_key_type: "secp256k1".to_string(),
            durability: DurabilityMode::default(),
            max_merge_depth: default_max_merge_depth(),
            at_rest_encryption: false,
            vector_memory_budget: default_vector_memory_budget(),
        }
    }
}

impl DatastoreConfig {
    /// The engine-neutral store tuning named by this config section.
    pub fn store_tuning(&self) -> storage::StoreTuning {
        storage::StoreTuning {
            memory_budget_bytes: self.memory_budget,
            block_cache_bytes: self.block_cache_size,
            write_buffer_bytes: self.write_buffer_size,
        }
    }

    /// The store options this section describes before durability and
    /// placement: the profile's sizing with the tuning over it for an
    /// on-disk store, the memory preset with the tuning over it for
    /// `store: memory`. A profile sizes an on-disk store only, so naming one
    /// other than `server` for a memory store is refused rather than ignored.
    pub fn store_options(&self) -> Result<storage::RegolithStoreOptions> {
        let invalid = |error: storage::corekv::Error| Error::InvalidConfig(error.to_string());
        match self.store {
            DatastoreType::Memory if self.store_profile != StoreProfile::Server => {
                Err(Error::InvalidConfig(format!(
                    "store profile {} sizes an on-disk store; a memory store keeps the memory \
                     preset, so leave datastore.store_profile (--store-profile) at server",
                    self.store_profile
                )))
            }
            DatastoreType::Memory => self.store_tuning().memory_options().map_err(invalid),
            _ => self
                .store_tuning()
                .options_for_profile(self.store_profile.into())
                .map_err(invalid),
        }
    }

    /// Validate the datastore configuration.
    pub fn validate(&self) -> Result<()> {
        // A merge takes at least the collection root, so 0 fails every one.
        if self.max_merge_depth == 0 {
            return Err(Error::InvalidConfig(
                "max merge depth must be at least 1".to_string(),
            ));
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_max_merge_depth_of_zero_is_refused() {
        let config = DatastoreConfig {
            max_merge_depth: 0,
            ..DatastoreConfig::default()
        };
        let error = config.validate().unwrap_err();
        assert!(
            error
                .to_string()
                .contains("max merge depth must be at least 1"),
            "{error}"
        );
        assert!(DatastoreConfig {
            max_merge_depth: 1,
            ..DatastoreConfig::default()
        }
        .validate()
        .is_ok());
    }
}

/// Network configuration. After legacy-key migration, an unknown key fails the
/// load, naming it: a misspelt `net.pinc_allowed_peers` would otherwise leave
/// the node accepting every peer without a word.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct NetConfig {
    pub p2p_disabled: bool,
    /// Peers dialed at start, each `<peer id>@<udp address>`.
    #[serde(default)]
    pub peers: Vec<String>,
    /// The IP address the pinc endpoint binds. Unset binds loopback
    /// (127.0.0.1), as Go's default `net.p2paddresses` does, so a node
    /// started with no P2P settings takes no connection from another host.
    /// A wildcard (`0.0.0.0`, `::`) listens on every interface and lists
    /// each interface's address, never loopback.
    #[serde(default)]
    pub pinc_bind_addr: Option<std::net::IpAddr>,
    /// The UDP port the pinc endpoint binds. Unset binds
    /// [`NetConfig::DEFAULT_PINC_PORT`], Go's default P2P port, so the node
    /// comes back on the address its peers hold after a restart. `0` lets the
    /// OS pick a port, which may change on each start.
    #[serde(default)]
    pub pinc_bind_port: Option<u16>,
    /// Addresses peers reach the node at that are on none of its
    /// interfaces, each `<ip>:<port>` (a public address in front of a NAT,
    /// a forwarded port). The node lists them first.
    #[serde(default)]
    pub pinc_public_addrs: Vec<std::net::SocketAddr>,
    /// Peer ids allowed to open an inbound connection. Empty (the default)
    /// accepts every peer, which is fine on a private network. Listing any id
    /// switches the node to accepting only the ids listed, which is what a
    /// node reachable from the internet needs: a topic is named by a
    /// content-derived collection id, identical for anyone holding the same
    /// schema, so an open node hands its documents to any peer that can name
    /// a collection.
    #[serde(default)]
    pub pinc_allowed_peers: Vec<String>,
    /// The pinc hubs topics run through, at most four, each `<peer
    /// id>@<address>` with one address: `<ip>:<port>` for the hub's UDP
    /// socket, `tcp://<ip>:<port>` for a plain TCP carrier, `ws://<ip>:<port>`
    /// or `wss://<ip>:<port>` for a WebSocket one. With no hubs, topic broadcasts
    /// and the KMS key exchange go directly to connected peers.
    #[serde(default)]
    pub pinc_hubs: Vec<String>,
    /// The most established sessions with peers the node holds, 1 to 65,536
    /// (default 64). pinc's session table, which the node's hubs share, holds
    /// the power of two at or above it, and pinc reserves about 360 KiB per
    /// slot of it when the node starts: at a power of two the hubs count
    /// against the limit. A peer that would go past either is refused, and no
    /// open session is closed to make room. A dial is checked against it only
    /// as it starts, so racing dials can go past it, up to the table
    /// (sourcenetwork/pinc#786). With P2P off it is not checked.
    #[serde(default = "default_pinc_max_connections")]
    pub pinc_max_connections: usize,
    /// A PEM certificate the node trusts besides the system's roots when it
    /// dials a `wss://` hub carrier, such as a self-signed hub's own.
    #[serde(default)]
    pub pinc_hub_ca: Option<std::path::PathBuf>,
    /// Per-peer rate limit burst capacity (max tokens in bucket). Default: 500.
    #[serde(default = "default_rate_limit_burst")]
    pub p2p_rate_limit_burst: u32,
    /// Per-peer rate limit refill rate (tokens per second). Default: 50.
    #[serde(default = "default_rate_limit_rate")]
    pub p2p_rate_limit_rate: f64,
    /// Max document IDs accepted in one DocSync request. Default: 1000.
    #[serde(default = "default_max_doc_sync_request_doc_ids")]
    pub p2p_max_doc_sync_request_doc_ids: usize,
    /// Max pending-DAG registrations held while block sync fetches missing
    /// links; overflow is nacked back to the pusher. Each source peer may use
    /// at most one quarter of this capacity. Default: 1000.
    #[serde(default = "default_max_pending_dags")]
    pub p2p_max_pending_dags: usize,
    /// Max concurrent DAG fetches across all peers. Default: 4.
    #[serde(default = "default_max_concurrent_dag_fetches")]
    pub p2p_max_concurrent_dag_fetches: usize,
    /// Max CAR serves run at once for peers catching up from this node.
    /// Default: 16.
    #[serde(default = "default_max_active_car_serves")]
    pub p2p_max_active_car_serves: usize,
    /// Max completion events (fetch completions, replies, peer lifecycle)
    /// handled at once by the event dispatcher, and peers asked at once by a
    /// document or branchable collection sync. A value below 1 counts as 1 and
    /// one above 2^58 - 1 (2^26 - 1 on a 32-bit node) as that limit.
    /// Replies to management requests
    /// use the same slots, so a low value can hold one past its 30-second
    /// timeout although the peer applied the request. Default: 16.
    #[serde(default = "default_max_active_completions")]
    pub p2p_max_active_completions: usize,
    /// Seconds an unacknowledged pending-DAG entry lives before eviction; an
    /// acknowledged entry does not expire. Default: 300.
    #[serde(default = "default_pending_dag_ttl_secs")]
    pub p2p_pending_dag_ttl_secs: u64,
    /// Re-announce blocks merged from peers on their gossip topics, so
    /// subscribers with no transport route to the author still receive them
    /// through whichever peer merged them. Signatures are verified on merge,
    /// so a rebroadcasting node never vouches for content it did not verify.
    /// Default: false.
    #[serde(default)]
    pub p2p_rebroadcast_on_merge: bool,
    /// Max queued outbound push jobs; overflow defers to the persisted retry
    /// ladder. Default: 1024.
    #[serde(default = "default_push_queue_capacity")]
    pub p2p_push_queue_capacity: usize,
    /// Max resident bytes across queued outbound push jobs. Default: 32 MiB.
    #[serde(default = "default_push_queue_byte_capacity")]
    pub p2p_push_queue_byte_capacity: usize,
    /// Max outbound push jobs concurrently in flight to one peer. Default: 4.
    #[serde(default = "default_max_active_pushes_per_peer")]
    pub p2p_max_active_pushes_per_peer: usize,
    /// The most calls (`/defra/rpc/0.1`) one peer may have running on this node
    /// over the P2P API, 1 to 1,024, the most all peers together may have.
    /// Default: 32.
    #[serde(default = "default_p2p_rpc_max_calls_per_peer")]
    pub p2p_rpc_max_calls_per_peer: usize,
    /// The most long-lived streams (`/defra/rpc-stream/0.1`: subscriptions, client
    /// signing, block backups) one peer may hold open on this node, 1 to 1,024.
    /// Default: 16.
    #[serde(default = "default_p2p_rpc_max_streams_per_peer")]
    pub p2p_rpc_max_streams_per_peer: usize,
    /// The most transactions one peer may have open on this node over the P2P
    /// API, whatever identities it acts as, 1 to 1,024. Default: 32.
    #[serde(default = "default_p2p_rpc_max_transactions_per_peer")]
    pub p2p_rpc_max_transactions_per_peer: usize,
    /// The most client-signing sessions one peer may run on this node, 1 to 32.
    /// Default: 4.
    #[serde(default = "default_p2p_rpc_max_signing_per_peer")]
    pub p2p_rpc_max_signing_per_peer: usize,
    /// The most block exports, block imports and store backup creates one peer
    /// may run at once on this node, 1 to 8, the most all peers together may
    /// run. Default: 2.
    #[serde(default = "default_p2p_rpc_max_backups_per_peer")]
    pub p2p_rpc_max_backups_per_peer: usize,
    /// The most items one call a peer makes over the P2P API may list: the names,
    /// IDs and addresses it acts on. A call past it is refused with status 400.
    /// At least 1. Default: 10,000.
    #[serde(default = "default_p2p_rpc_max_list_items")]
    pub p2p_rpc_max_list_items: usize,
}

fn default_pinc_max_connections() -> usize {
    defra_pinc::PincEndpointConfig::DEFAULT_MAX_CONNECTIONS
}
fn default_rate_limit_burst() -> u32 {
    500
}
fn default_rate_limit_rate() -> f64 {
    50.0
}
fn default_max_doc_sync_request_doc_ids() -> usize {
    p2p::sync::DEFAULT_MAX_DOC_SYNC_REQUEST_DOC_IDS
}
fn default_max_pending_dags() -> usize {
    p2p::sync::DEFAULT_MAX_PENDING_DAGS
}
fn default_max_concurrent_dag_fetches() -> usize {
    p2p::sync::DEFAULT_MAX_CONCURRENT_DAG_FETCHES
}
fn default_max_active_car_serves() -> usize {
    p2p::sync::DEFAULT_MAX_ACTIVE_CAR_SERVES
}
fn default_max_active_completions() -> usize {
    p2p::sync::DEFAULT_MAX_ACTIVE_COMPLETIONS
}
fn default_pending_dag_ttl_secs() -> u64 {
    p2p::sync::PENDING_DAG_TTL.as_secs()
}
fn default_push_queue_capacity() -> usize {
    p2p::sync::DEFAULT_PUSH_QUEUE_CAPACITY
}
fn default_push_queue_byte_capacity() -> usize {
    p2p::sync::DEFAULT_PUSH_QUEUE_BYTE_CAPACITY
}
fn default_max_active_pushes_per_peer() -> usize {
    p2p::sync::DEFAULT_MAX_ACTIVE_PUSHES_PER_PEER
}
fn default_p2p_rpc_max_calls_per_peer() -> usize {
    RpcLimits::default().calls_per_peer
}
fn default_p2p_rpc_max_streams_per_peer() -> usize {
    RpcLimits::default().streams_per_peer
}
fn default_p2p_rpc_max_transactions_per_peer() -> usize {
    RpcLimits::default().transactions_per_peer
}
fn default_p2p_rpc_max_signing_per_peer() -> usize {
    RpcLimits::default().signing_per_peer
}
fn default_p2p_rpc_max_backups_per_peer() -> usize {
    RpcLimits::default().backups_per_peer
}
fn default_p2p_rpc_max_list_items() -> usize {
    RpcLimits::default().max_list_items
}
impl Default for NetConfig {
    fn default() -> Self {
        Self {
            p2p_disabled: false,
            peers: Vec::new(),
            pinc_bind_addr: None,
            pinc_bind_port: None,
            pinc_public_addrs: Vec::new(),
            pinc_allowed_peers: Vec::new(),
            pinc_hubs: Vec::new(),
            pinc_max_connections: default_pinc_max_connections(),
            pinc_hub_ca: None,
            p2p_rate_limit_burst: default_rate_limit_burst(),
            p2p_rate_limit_rate: default_rate_limit_rate(),
            p2p_max_doc_sync_request_doc_ids: default_max_doc_sync_request_doc_ids(),
            p2p_max_pending_dags: default_max_pending_dags(),
            p2p_max_concurrent_dag_fetches: default_max_concurrent_dag_fetches(),
            p2p_max_active_car_serves: default_max_active_car_serves(),
            p2p_max_active_completions: default_max_active_completions(),
            p2p_pending_dag_ttl_secs: default_pending_dag_ttl_secs(),
            p2p_rebroadcast_on_merge: false,
            p2p_push_queue_capacity: default_push_queue_capacity(),
            p2p_push_queue_byte_capacity: default_push_queue_byte_capacity(),
            p2p_max_active_pushes_per_peer: default_max_active_pushes_per_peer(),
            p2p_rpc_max_calls_per_peer: default_p2p_rpc_max_calls_per_peer(),
            p2p_rpc_max_streams_per_peer: default_p2p_rpc_max_streams_per_peer(),
            p2p_rpc_max_transactions_per_peer: default_p2p_rpc_max_transactions_per_peer(),
            p2p_rpc_max_signing_per_peer: default_p2p_rpc_max_signing_per_peer(),
            p2p_rpc_max_backups_per_peer: default_p2p_rpc_max_backups_per_peer(),
            p2p_rpc_max_list_items: default_p2p_rpc_max_list_items(),
        }
    }
}

impl NetConfig {
    /// The UDP port the pinc endpoint binds when `pinc_bind_port` is unset:
    /// 9171, the port Go DefraDB listens on by default.
    pub const DEFAULT_PINC_PORT: u16 = 9171;

    /// The address the pinc endpoint binds: `pinc_bind_addr`, loopback when
    /// unset, on `pinc_bind_port`, [`Self::DEFAULT_PINC_PORT`] when unset.
    pub fn pinc_bind(&self) -> std::net::SocketAddr {
        std::net::SocketAddr::new(
            self.pinc_bind_addr
                .unwrap_or(std::net::IpAddr::from([127, 0, 0, 1])),
            self.pinc_bind_port.unwrap_or(Self::DEFAULT_PINC_PORT),
        )
    }

    /// Validate the network configuration: what the pinc endpoint would
    /// refuse at start is refused here first, with the endpoint's words.
    pub fn validate(&self) -> Result<()> {
        if self.p2p_disabled {
            return Ok(());
        }
        for addr in self.peers.iter().chain(&self.pinc_hubs) {
            defra_pinc::parse_public_peer_addr(addr)
                .map_err(|e| Error::InvalidConfig(format!("invalid pinc address {addr}: {e}")))?;
        }
        // A hub ticket is checked for what the endpoint would refuse, so a
        // scheme it does not speak fails here with the endpoint's words.
        defra_pinc::check_hub_tickets(&self.pinc_hubs)
            .map_err(|e| Error::InvalidConfig(e.to_string()))?;
        defra_pinc::check_hub_count(self.pinc_hubs.len())
            .map_err(|e| Error::InvalidConfig(e.to_string()))?;
        for id in &self.pinc_allowed_peers {
            defra_pinc::check_allowed_peer(id).map_err(|e| Error::InvalidConfig(e.to_string()))?;
        }
        defra_pinc::PincEndpointConfig::check_max_connections(self.pinc_max_connections)
            .map_err(|e| Error::InvalidConfig(e.to_string()))?;
        self.rpc_limits()
            .validate()
            .map_err(|e| Error::InvalidConfig(e.to_string()))?;
        Ok(())
    }

    /// What bounds a peer over the P2P API, as these settings give it.
    pub fn rpc_limits(&self) -> RpcLimits {
        RpcLimits {
            calls_per_peer: self.p2p_rpc_max_calls_per_peer,
            streams_per_peer: self.p2p_rpc_max_streams_per_peer,
            transactions_per_peer: self.p2p_rpc_max_transactions_per_peer,
            signing_per_peer: self.p2p_rpc_max_signing_per_peer,
            backups_per_peer: self.p2p_rpc_max_backups_per_peer,
            max_list_items: self.p2p_rpc_max_list_items,
            ..RpcLimits::default()
        }
    }
}

/// Keyring configuration
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct KeyringConfig {
    pub backend: KeyringBackend,
    pub path: String,
    pub namespace: String,
    pub disabled: bool,
}

impl Default for KeyringConfig {
    fn default() -> Self {
        Self {
            backend: KeyringBackend::File,
            path: "keys".to_string(),
            namespace: "defradb".to_string(),
            disabled: false,
        }
    }
}

/// Access Control Policy (ACP) configuration.
///
/// ACP provides two levels of access control:
/// - Node Access Control (NAC): Controls access to node-level operations
/// - Document Access Control (DAC): Controls access to individual documents
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct AcpConfig {
    /// Enable Node Access Control (NAC).
    ///
    /// When enabled, node operations require authentication and authorization.
    /// Default: false (all operations allowed without authentication)
    pub node_enable: bool,

    /// The DID that owns node access control when it is first set up on the
    /// store (`defradb start --node-acp-owner`). Naming one enables NAC at
    /// startup without a private key on the node; a store whose NAC was set
    /// up before keeps its first owner.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub node_owner: Option<String>,

    /// Document ACP type.
    ///
    /// - `none`: No document-level access control (default)
    /// - `local`: Local Zanzibar-based access control
    /// - `vera`: Vera access control
    pub document_type: AcpDocumentType,

    /// vera.rs JSON-RPC endpoint (e.g., "http://localhost:8545")
    #[cfg(feature = "vera")]
    #[serde(default)]
    pub vera_address: String,

    /// Maximum age in seconds of a verified Vera ACP revision.
    #[cfg(feature = "vera")]
    #[serde(default = "default_vera_trust_period")]
    pub vera_trust_period: u64,

    /// Trusted Vera consensus public key from operator configuration (hex).
    #[cfg(feature = "vera")]
    #[serde(default)]
    pub vera_consensus_key: String,

    /// Identifier of the Vera deployment's genesis block from operator
    /// configuration (hex). With it the node follows the deployment when
    /// another of the account's devices becomes the active one; without it
    /// every term above 0 is refused and, after such a switch, every verified
    /// read fails until it is set.
    #[cfg(feature = "vera")]
    #[serde(default)]
    pub vera_genesis_id: String,

    /// Vera deployment identifier used to bind native submissions.
    #[cfg(feature = "vera")]
    #[serde(default)]
    pub vera_deployment_id: Option<u64>,

    /// Operator keys of the embedded Vera deployment: lowercase hexadecimal
    /// compressed secp256k1 keys, and `did:key` for Ed25519 and P-256 keys.
    /// Empty: the node identity is the only operator.
    #[cfg(feature = "embedded-vera")]
    #[serde(default)]
    pub vera_embedded_operators: Vec<String>,

    /// How many distinct operator approvals an administrative change of the
    /// embedded Vera deployment needs. Unset: one.
    #[cfg(feature = "embedded-vera")]
    #[serde(default)]
    pub vera_embedded_threshold: Option<u16>,

    /// Consensus listener of the embedded Vera node. The default keeps it on
    /// loopback with a port the system picks.
    #[cfg(feature = "embedded-vera")]
    #[serde(default = "default_vera_embedded_listen")]
    pub vera_embedded_listen: String,

    /// Account the client names as the token's authorized account when it
    /// talks to a node using remote document ACP (Go: `--remote-dac-address`).
    #[serde(default)]
    pub remote_address: String,

    /// Request timeout in seconds for vera.rs network calls. Default: 5.
    #[serde(default = "default_acp_request_timeout")]
    pub request_timeout: u64,

    /// Receipt polling timeout in seconds for vera.rs transactions. Default: 30.
    #[serde(default = "default_acp_receipt_timeout")]
    pub receipt_timeout: u64,
}

#[cfg(feature = "vera")]
fn default_vera_trust_period() -> u64 {
    vera::AcpTuning::default().trust_period.as_secs()
}

fn default_acp_request_timeout() -> u64 {
    5
}
fn default_acp_receipt_timeout() -> u64 {
    30
}
#[cfg(feature = "embedded-vera")]
fn default_vera_embedded_listen() -> String {
    "127.0.0.1:0".to_string()
}

impl Default for AcpConfig {
    fn default() -> Self {
        Self {
            node_enable: false,
            node_owner: None,
            document_type: AcpDocumentType::None,
            #[cfg(feature = "vera")]
            vera_address: String::new(),
            #[cfg(feature = "vera")]
            vera_trust_period: default_vera_trust_period(),
            #[cfg(feature = "vera")]
            vera_consensus_key: String::new(),
            #[cfg(feature = "vera")]
            vera_genesis_id: String::new(),
            #[cfg(feature = "vera")]
            vera_deployment_id: None,
            #[cfg(feature = "embedded-vera")]
            vera_embedded_operators: Vec::new(),
            #[cfg(feature = "embedded-vera")]
            vera_embedded_threshold: None,
            #[cfg(feature = "embedded-vera")]
            vera_embedded_listen: default_vera_embedded_listen(),
            remote_address: String::new(),
            request_timeout: default_acp_request_timeout(),
            receipt_timeout: default_acp_receipt_timeout(),
        }
    }
}

impl AcpConfig {
    /// Validate ACP tuning parameters.
    pub fn validate(&self) -> Result<()> {
        #[cfg(feature = "vera")]
        vera::AcpTuning::validate_trust_period(std::time::Duration::from_secs(
            self.vera_trust_period,
        ))
        .map_err(|error| Error::InvalidConfig(error.to_string()))?;
        if self.request_timeout == 0 {
            return Err(Error::InvalidConfig(
                "acp_request_timeout must be > 0: \
                 a zero timeout disables the deadline and requests may hang indefinitely"
                    .into(),
            ));
        }
        if self.receipt_timeout == 0 {
            return Err(Error::InvalidConfig(
                "acp_receipt_timeout must be > 0: \
                 a zero timeout means vera.rs transaction receipts are never awaited"
                    .into(),
            ));
        }
        self.node_owner_did()?;
        Ok(())
    }

    /// Whether node access control is enabled at startup: by
    /// `--node-acp-enable`, or by naming its owner.
    pub fn node_enabled_at_start(&self) -> bool {
        self.node_enable || self.node_owner.is_some()
    }

    /// The DID `node_owner` names, if any.
    pub fn node_owner_did(&self) -> Result<Option<identity::Did>> {
        self.node_owner
            .as_deref()
            .map(|owner| {
                identity::Did::new(owner).map_err(|error| {
                    Error::InvalidConfig(format!("node ACP owner {owner:?} is not a DID: {error}"))
                })
            })
            .transpose()
    }
}
