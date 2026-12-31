//! Start command implementation

pub(crate) mod at_rest_key;
mod fd_limit;
mod node;
pub(crate) mod node_identity;
pub(crate) mod p2p;
mod pool_args;
mod purge;
mod run;
mod server;
mod server_acp;
#[cfg(feature = "embedded-vera")]
mod server_acp_embedded;
mod server_http;
mod server_p2p;
mod server_query;

use clap::Args;

use crate::config::{Config, NetSetting};
use crate::error::{Error, Result};
use identity::Identity;
use storage::backends::DurabilityMode;

pub use node::Node;
pub(crate) use node::{embedding_api_key, regolith_options};
pub use pool_args::{StartCommand, WorkerArgs};

const DEV_MODE_BANNER: &str = r#"
******************************************
**     DEVELOPMENT MODE IS ENABLED      **
** ------------------------------------ **
**   if this is a production database   **
** disable development mode and restart **
**   or you may risk losing all data    **
******************************************
"#;

/// Arguments for the start command
#[derive(Args, Debug)]
pub struct StartArgs {
    /// Emit a Chrome trace file for profiling
    #[arg(long)]
    pub profile: bool,

    /// Peers to dial at start, each `<peer id>@<udp address>`
    #[arg(long, value_delimiter = ',')]
    pub peers: Option<Vec<String>>,

    /// The IP address the pinc endpoint binds (default: 127.0.0.1, so only
    /// this host can connect; 0.0.0.0 listens on every interface)
    #[arg(long)]
    pub pinc_bind_addr: Option<std::net::IpAddr>,

    /// The UDP port the pinc endpoint binds (default: 9171, Go's, so the
    /// node keeps its address across restarts; 0 lets the OS pick one, which
    /// may change on each start)
    #[arg(long)]
    pub pinc_bind_port: Option<u16>,

    /// Addresses peers reach this node at that are on none of its
    /// interfaces (a public address in front of a NAT), each `<ip>:<port>`
    #[arg(long, value_delimiter = ',')]
    pub pinc_public_addrs: Option<Vec<std::net::SocketAddr>>,

    /// The pinc hubs topics run through, each `<peer id>@<address>` with one
    /// address: `<ip>:<port>` for UDP, `tcp://<ip>:<port>` for a plain TCP
    /// carrier, `ws://<ip>:<port>` or `wss://<ip>:<port>` for a WebSocket one
    #[arg(long, value_delimiter = ',')]
    pub pinc_hubs: Option<Vec<String>>,

    /// A PEM certificate the node trusts besides the system's roots when it
    /// dials a `wss://` hub carrier (a self-signed hub's own)
    #[arg(long)]
    pub pinc_hub_ca: Option<std::path::PathBuf>,

    /// Peer ids allowed to open an inbound connection (default: any peer)
    #[arg(long, value_delimiter = ',')]
    pub pinc_allowed_peers: Option<Vec<String>>,

    /// The most established pinc sessions with peers, 1 to 65536 (default: 64).
    /// pinc reserves about 360 KiB per slot when the node starts, for the
    /// power of two at or above this; the node's hubs share those slots. A
    /// peer past the limit is refused; no open session is closed for it
    #[arg(long)]
    pub pinc_max_connections: Option<usize>,

    /// Specify the maximum number of retries per transaction
    #[arg(long)]
    pub max_txn_retries: Option<u32>,

    /// Specify the datastore to use (supported: regolith, memory)
    #[arg(long)]
    pub store: Option<String>,

    /// Store sizing profile for an on-disk store: server, embedded or wasm (sizing only; key and value limits stay the server's)
    #[arg(long, env = "DEFRA_STORE_PROFILE")]
    pub store_profile: Option<String>,

    /// Specify the datastore value log file size (in bytes)
    #[arg(long)]
    pub valuelogfilesize: Option<u64>,

    /// Total store memory budget in bytes, split between the block cache and the memtables
    #[arg(long, value_name = "BYTES", env = "DEFRA_STORE_MEMORY_BUDGET")]
    pub store_memory_budget: Option<u64>,

    /// Store block-cache size in bytes; zero disables the cache
    #[arg(long, value_name = "BYTES", env = "DEFRA_STORE_BLOCK_CACHE_SIZE")]
    pub store_block_cache_size: Option<u64>,

    /// Store write-buffer size in bytes
    #[arg(long, value_name = "BYTES", env = "DEFRA_STORE_WRITE_BUFFER_SIZE")]
    pub store_write_buffer_size: Option<u64>,

    /// Bytes vector indexes may keep in memory between searches, across every
    /// index on the node (default: 268435456, 256 MiB)
    #[arg(long)]
    pub vector_memory_budget: Option<u64>,

    /// Disable the peer-to-peer network synchronization system
    #[arg(long, num_args = 0..=1, require_equals = true, default_missing_value = "true", value_parser = crate::cli::bool_value_parser())]
    pub no_p2p: Option<bool>,

    /// List of origins to allow for CORS requests
    #[arg(long, value_delimiter = ',')]
    pub allowed_origins: Option<Vec<String>>,

    /// Path to the public key for TLS
    #[arg(long)]
    pub pubkeypath: Option<String>,

    /// Path to the private key for TLS
    #[arg(long)]
    pub privkeypath: Option<String>,

    /// Skip generating an encryption key. Encryption at rest will be disabled.
    #[arg(long, num_args = 0..=1, require_equals = true, default_missing_value = "true", value_parser = crate::cli::bool_value_parser())]
    pub no_encryption: Option<bool>,

    /// Disable signing of commits
    #[arg(long, num_args = 0..=1, require_equals = true, default_missing_value = "true", value_parser = crate::cli::bool_value_parser())]
    pub no_signing: Option<bool>,

    /// Default key type to generate new node identity
    #[arg(long)]
    pub default_key_type: Option<String>,

    /// Skip generating a searchable encryption key
    #[arg(long, num_args = 0..=1, require_equals = true, default_missing_value = "true", value_parser = crate::cli::bool_value_parser())]
    pub no_searchable_encryption: Option<bool>,

    /// Enable engine file encryption at rest for the storage backend,
    /// keyed by the keyring `encryption-key`. Default: false.
    #[arg(long, num_args = 0..=1, require_equals = true, default_missing_value = "true")]
    pub at_rest_encryption: Option<bool>,

    /// Private key used to authenticate with ACP: hex, its type read by its
    /// length, or `<type>:<hex>` for any type (`secp256r1:<hex>`).
    ///
    /// With the YubiKey backend, specify a PIV slot for the node ACP owner.
    /// Otherwise, the key type is auto-detected from the key length:
    /// - 64 bytes (128 hex chars) -> Ed25519
    /// - 32 bytes (64 hex chars) -> secp256k1
    #[arg(short = 'i', long)]
    pub identity: Option<String>,

    /// Enable node access control owned by this DID, with no private key on
    /// the node. The owner is set only the first time node access control is
    /// set up on the store: a later start naming another keeps the first
    /// and logs a warning. Takes precedence over `--identity` as the owner.
    #[arg(long)]
    pub node_acp_owner: Option<String>,

    /// Retry intervals for the replicator (comma-separated seconds)
    #[arg(long, value_delimiter = ',')]
    pub replicator_retry_intervals: Option<Vec<u32>>,

    /// Storage durability mode: "immediate" (default, fsync every commit) or
    /// "eventual" (defer fsync to OS for higher write throughput)
    #[arg(long)]
    pub durability: Option<String>,

    /// Signer type: "local" (default) or "orbis" (Orbis ring threshold signing)
    #[cfg(feature = "orbis")]
    #[arg(long)]
    pub signer_type: Option<String>,

    /// Orbis gRPC endpoint (required when --signer-type=orbis)
    #[cfg(feature = "orbis")]
    #[arg(long)]
    pub signer_orbis_endpoint: Option<String>,

    /// Registered Orbis derivation ID (required when --signer-type=orbis)
    #[cfg(feature = "orbis")]
    #[arg(long)]
    pub signer_orbis_derivation_id: Option<String>,

    /// Independently provisioned BLS public key, hex encoded
    #[cfg(feature = "orbis")]
    #[arg(long)]
    pub signer_orbis_public_key: Option<String>,

    /// Hex private key this node authenticates to the Orbis ring with,
    /// separately from `--identity`.
    ///
    /// The ring authenticates a Sign request by a JWT whose algorithm follows
    /// the key type, and it accepts EdDSA (ed25519) only. `--identity` is also
    /// the key that signs Vera transactions, which must be
    /// secp256k1. One key therefore cannot serve both roles: without this
    /// flag a node with a secp256k1 identity presents an ES256K token and the
    /// ring rejects it as an unknown algorithm.
    ///
    /// Defaults to `--identity` when unset, which keeps the previous behaviour
    /// for a node whose identity is already ed25519.
    #[cfg(feature = "orbis")]
    #[arg(long)]
    pub signer_orbis_identity: Option<String>,

    /// Max request body size in bytes (0 = unlimited, default)
    #[arg(long)]
    pub max_body_size: Option<u64>,

    /// Max schema request body size in bytes (0 = unlimited, default)
    #[arg(long)]
    pub max_schema_size: Option<u64>,

    /// Max bytes a backup import may upload over HTTP, counted as it streams;
    /// a larger upload is refused before it is read (0 = unlimited, default)
    #[arg(long)]
    pub max_backup_size: Option<u64>,

    /// Request timeout in seconds (0 = no timeout, default: 300)
    #[arg(long)]
    pub request_timeout: Option<u64>,

    /// Bound on waiting for a transaction commit in milliseconds
    /// (0 = no bound, default: 0)
    #[arg(long)]
    pub commit_timeout_ms: Option<u64>,

    /// Max concurrent HTTP requests (0 = unlimited, default: 1000)
    #[arg(long)]
    pub max_concurrent_requests: Option<usize>,

    /// DAG traversal depth limit; longer document histories resume in bounded turns
    #[arg(long)]
    pub max_merge_depth: Option<usize>,

    /// Bound on each step of a GraphQL request, mutations included: preparing it, and each
    /// attempt at running it. In seconds (0 = no timeout, default: 30)
    #[arg(long)]
    pub query_timeout: Option<u64>,

    /// Run queries without compiling them
    #[arg(long, num_args = 0..=1, require_equals = true, default_missing_value = "true", value_parser = crate::cli::bool_value_parser())]
    pub no_compiled_queries: Option<bool>,

    /// Do not tell peers the query shapes compiled, and do not prepare theirs
    #[arg(long, num_args = 0..=1, require_equals = true, default_missing_value = "true", value_parser = crate::cli::bool_value_parser())]
    pub no_compiled_query_sharing: Option<bool>,

    /// On-disk limit of the compiled queries in bytes (at least 16777216, default: 536870912)
    #[arg(long)]
    pub compiled_query_cache_bytes: Option<u64>,

    /// Max idle age for explicit HTTP transactions in seconds (0 = disabled, default: 600)
    #[arg(long)]
    pub transaction_idle_timeout: Option<u64>,

    /// Interval between explicit HTTP transaction cleanup sweeps in seconds (default: 60)
    #[arg(long)]
    pub transaction_cleanup_interval: Option<u64>,

    /// Max GraphQL selection nesting depth (0 = unlimited, default: 20)
    #[arg(long)]
    pub query_max_depth: Option<usize>,

    /// Max fields at any GraphQL selection level (0 = unlimited, default: 100)
    #[arg(long)]
    pub query_max_width: Option<usize>,

    /// Max recursive filter nesting depth (0 = unlimited, default: 50)
    #[arg(long)]
    pub query_max_filter_depth: Option<usize>,

    /// Max fragments one spread chain nests, from 1 to what a query thread's stack holds (default: 32)
    #[arg(long, env = "DEFRA_QUERY_MAX_FRAGMENT_NESTING")]
    pub query_max_fragment_nesting: Option<usize>,

    /// Max target documents one general join (`_join`) indexes before its query is refused (0 = unlimited, default: 1000000)
    #[arg(long, env = "DEFRA_QUERY_MAX_JOIN_ROWS")]
    pub query_max_join_rows: Option<usize>,

    /// Per-peer rate limit burst capacity (max tokens). Default: 500.
    #[arg(long, env = "DEFRA_P2P_RATE_LIMIT_BURST")]
    pub p2p_rate_limit_burst: Option<u32>,

    /// Per-peer rate limit refill rate (tokens per second). Default: 50.
    #[arg(long, env = "DEFRA_P2P_RATE_LIMIT_RATE")]
    pub p2p_rate_limit_rate: Option<f64>,

    /// Max document IDs accepted in one DocSync request. Default: 1000.
    #[arg(long)]
    pub p2p_max_doc_sync_request_doc_ids: Option<usize>,

    /// Max pending-DAG registrations awaiting block sync completion; overflow is
    /// nacked back to the pusher. Each source peer may use at most one quarter.
    /// Default: 1000.
    #[arg(long, env = "DEFRA_P2P_MAX_PENDING_DAGS")]
    pub p2p_max_pending_dags: Option<usize>,

    /// Max concurrent DAG fetches across all peers. Default: 4.
    #[arg(long, env = "DEFRA_P2P_MAX_CONCURRENT_DAG_FETCHES")]
    pub p2p_max_concurrent_dag_fetches: Option<usize>,

    /// Max CAR serves run at once for peers catching up from this node.
    /// Default: 16.
    #[arg(long, env = "DEFRA_P2P_MAX_ACTIVE_CAR_SERVES")]
    pub p2p_max_active_car_serves: Option<usize>,

    /// Max completion events handled at once by the P2P event dispatcher, and
    /// peers asked at once by a document or branchable collection sync. A value
    /// below 1 counts as 1 and one above 2^58 - 1 (2^26 - 1 on a 32-bit node)
    /// as that limit. Replies to management requests
    /// use the same slots, so a low value can hold one past its 30-second
    /// timeout although the peer applied the request. Default: 16.
    #[arg(long, env = "DEFRA_P2P_MAX_ACTIVE_COMPLETIONS")]
    pub p2p_max_active_completions: Option<usize>,

    /// Seconds an unacknowledged pending-DAG entry lives before eviction; an
    /// acknowledged entry does not expire. Default: 300.
    #[arg(long, env = "DEFRA_P2P_PENDING_DAG_TTL_SECS")]
    pub p2p_pending_dag_ttl_secs: Option<u64>,

    /// Re-announce blocks merged from peers on their gossip topics, so
    /// subscribers with no transport route to the author still receive them
    /// through whichever peer merged them (multi-hop propagation). Bare
    /// `--p2p-rebroadcast-on-merge` enables; `=false` (or the environment
    /// variable set to `false`) disables, overriding the config file.
    /// Default: off.
    #[arg(
        long,
        env = "DEFRA_P2P_REBROADCAST_ON_MERGE",
        num_args = 0..=1,
        require_equals = true,
        default_missing_value = "true"
    )]
    pub p2p_rebroadcast_on_merge: Option<bool>,

    /// Max queued outbound push jobs; overflow defers to the persisted retry
    /// ladder. Default: 1024.
    #[arg(long, env = "DEFRA_P2P_PUSH_QUEUE_CAPACITY")]
    pub p2p_push_queue_capacity: Option<usize>,

    /// Max resident bytes across queued outbound push jobs. Default: 32 MiB.
    #[arg(long, env = "DEFRA_P2P_PUSH_QUEUE_BYTES")]
    pub p2p_push_queue_byte_capacity: Option<usize>,

    /// Max outbound push jobs concurrently in flight to one peer. Default: 4.
    #[arg(long, env = "DEFRA_P2P_MAX_ACTIVE_PUSHES_PER_PEER")]
    pub p2p_max_active_pushes_per_peer: Option<usize>,

    /// The most calls one peer may have running on this node over the P2P API,
    /// 1 to 1024. Default: 32.
    #[arg(long, env = "DEFRA_P2P_RPC_MAX_CALLS_PER_PEER")]
    pub p2p_rpc_max_calls_per_peer: Option<usize>,

    /// The most streams (subscriptions, client signing, block backups) one peer
    /// may hold open on this node over the P2P API, 1 to 1024. Default: 16.
    #[arg(long, env = "DEFRA_P2P_RPC_MAX_STREAMS_PER_PEER")]
    pub p2p_rpc_max_streams_per_peer: Option<usize>,

    /// The most transactions one peer may have open on this node over the P2P
    /// API, 1 to 1024. Default: 32.
    #[arg(long, env = "DEFRA_P2P_RPC_MAX_TRANSACTIONS_PER_PEER")]
    pub p2p_rpc_max_transactions_per_peer: Option<usize>,

    /// The most client-signing sessions one peer may run on this node, 1 to 32.
    /// Default: 4.
    #[arg(long, env = "DEFRA_P2P_RPC_MAX_SIGNING_PER_PEER")]
    pub p2p_rpc_max_signing_per_peer: Option<usize>,

    /// The most block exports, block imports and store backup creates one peer
    /// may run at once on this node, 1 to 8. Default: 2.
    #[arg(long, env = "DEFRA_P2P_RPC_MAX_BACKUPS_PER_PEER")]
    pub p2p_rpc_max_backups_per_peer: Option<usize>,

    /// The most items one call a peer makes over the P2P API may list, at least
    /// 1. A call past it is refused with status 400. Default: 10000.
    #[arg(long, env = "DEFRA_P2P_RPC_MAX_LIST_ITEMS")]
    pub p2p_rpc_max_list_items: Option<usize>,

    /// Address for Postgres wire protocol compatibility (e.g., "127.0.0.1:5433")
    #[cfg(feature = "postgres")]
    #[arg(long)]
    pub pg_address: Option<String>,

    /// Refuse plaintext clients on the Postgres wire endpoint (requires TLS)
    #[cfg(feature = "postgres")]
    #[arg(
        long,
        env = "DEFRA_PG_REQUIRE_TLS",
        num_args = 0..=1,
        require_equals = true,
        default_missing_value = "true",
        value_parser = crate::cli::bool_value_parser()
    )]
    pub pg_require_tls: Option<bool>,

    /// Working memory per Postgres JOIN in bytes (default: 64 MiB). Zero allows no working memory, not unlimited.
    #[cfg(feature = "postgres")]
    #[arg(long, env = "DEFRA_PG_JOIN_MEMORY_BYTES")]
    pub pg_join_memory_bytes: Option<usize>,

    /// ACP request timeout in seconds for vera.rs calls (default: 5)
    #[arg(long, env = "DEFRA_ACP_REQUEST_TIMEOUT")]
    pub acp_request_timeout: Option<u64>,

    /// ACP receipt polling timeout in seconds for vera.rs transactions (default: 30)
    #[arg(long, env = "DEFRA_ACP_RECEIPT_TIMEOUT")]
    pub acp_receipt_timeout: Option<u64>,

    /// OpenAI-compatible embedding base URL (without /embeddings suffix)
    #[arg(long, env = "DEFRA_EMBEDDING_URL")]
    pub embedding_url: Option<String>,

    /// Embedding model name used when schema model is empty
    #[arg(long, env = "DEFRA_EMBEDDING_MODEL")]
    pub embedding_model: Option<String>,

    /// Environment variable name containing the embedding API key
    #[arg(long, env = "DEFRA_EMBEDDING_API_KEY_ENV")]
    pub embedding_api_key_env: Option<String>,
}

impl StartArgs {
    /// Execute the start command, serving on the network runtime `edge`.
    pub async fn execute(self, mut config: Config, edge: edge::Edge) -> Result<()> {
        // Apply start-specific flags to config
        self.apply_to_config(&mut config)?;

        // Create config if it doesn't exist
        config.create_if_missing()?;

        // Show development mode banner
        if config.development {
            eprintln!("{}", DEV_MODE_BANNER);
        }

        let (user_identity, hardware_owner) =
            if config.keyring.backend == crate::config::KeyringBackend::YubiKey {
                let slot = yubikey_owner_slot(self.identity.as_deref())?;
                let did = super::yubikey::owner_did(&config, slot)?;
                tracing::debug!("YubiKey identity available as node ACP owner: {did}");
                config.keyring.backend = crate::config::KeyringBackend::File;
                (None, Some(did))
            } else {
                (self.parse_user_identity()?, None)
            };

        refuse_vera_for_a_card_owner(hardware_owner.as_ref(), config.acp.document_type.is_vera())?;

        // Set up Orbis remote signer if configured, held across every run
        // of the node a purge starts.
        #[cfg(feature = "orbis")]
        let _orbis_signer = match self.signer_type.as_deref() == Some("orbis") {
            true => Some(self.setup_orbis_signer(&user_identity, &edge).await?),
            false => None,
        };

        // regolith keeps a descriptor per live SSTable; a service manager's
        // default soft limit (256 under macOS launchd) runs out.
        fd_limit::raise_nofile_limit();

        // A purge restarts the node on the address it served, as Go's
        // PurgeAndRestart does: bound once, so a port 0 stays the same port.
        let address: std::net::SocketAddr =
            config
                .api
                .address
                .parse()
                .map_err(|e: std::net::AddrParseError| {
                    crate::error::Error::InvalidApiAddress(
                        config.api.address.clone(),
                        e.to_string(),
                    )
                })?;
        let listener = std::net::TcpListener::bind(address).map_err(|e| {
            crate::error::Error::InvalidConfig(format!("failed to bind to {address}: {e}"))
        })?;
        config.api.address = listener.local_addr()?.to_string();
        let mut signals = run::Signals::new()?;
        loop {
            let node = Node::new_with_owner(
                config.clone(),
                user_identity.clone(),
                hardware_owner.clone(),
                edge.clone(),
            )
            .await?
            .with_http_listener(listener.try_clone()?);
            match node.run_until(&mut signals).await? {
                run::RunOutcome::Stopped => return Ok(()),
                run::RunOutcome::Purged(target) => {
                    tracing::info!("Purging the store and restarting the node");
                    edge.spawn_blocking(move || storage::wipe(&target))
                        .await
                        .map_err(|e| crate::error::Error::PurgeTeardown(e.to_string()))??;
                }
            }
        }
    }

    /// Set up Orbis ring threshold signing.
    ///
    /// Connects to the Orbis ring, derives the BLS public key, and holds
    /// a SigningConfig with a remote signer under the signer's DID until the
    /// returned hold is dropped.
    #[cfg(feature = "orbis")]
    async fn setup_orbis_signer(
        &self,
        user_identity: &Option<std::sync::Arc<identity::RawIdentity>>,
        edge: &edge::Edge,
    ) -> Result<defra_core::signing::IdentityHold> {
        let service_identity = match self.parse_orbis_service_identity()? {
            Some(identity) => identity,
            None => user_identity.as_ref().cloned().ok_or_else(|| {
                Error::InvalidConfig(
                    "--identity or --signer-orbis-identity is required when \
                     --signer-type=orbis (service key signs JWTs for Orbis auth)"
                        .into(),
                )
            })?,
        };

        Self::require_ed25519_service_key(
            service_identity.key_type(),
            self.signer_orbis_identity.is_some(),
        )?;

        let endpoint = self.signer_orbis_endpoint.as_ref().ok_or_else(|| {
            Error::InvalidConfig("--signer-orbis-endpoint required for orbis signer".into())
        })?;

        let derivation_id = self.signer_orbis_derivation_id.as_ref().ok_or_else(|| {
            Error::InvalidConfig("--signer-orbis-derivation-id required for orbis signer".into())
        })?;
        let public_key = self.signer_orbis_public_key.as_ref().ok_or_else(|| {
            Error::InvalidConfig("--signer-orbis-public-key required for orbis signer".into())
        })?;
        let public_key = hex::decode(public_key)
            .map_err(|e| Error::InvalidConfig(format!("invalid Orbis public key: {e}")))?;
        let client = orbis::OrbisClient::new(
            endpoint.clone(),
            derivation_id.clone(),
            public_key,
            service_identity.clone(),
            edge.clone(),
        )
        .await
        .map_err(|e| Error::InvalidConfig(format!("Orbis signer setup failed: {}", e)))?;

        let signer_did = client.signer_did().to_string();
        let public_key_bytes = client.public_key_bytes().to_vec();
        let public_key_hex = client.public_key_hex().to_string();

        let hold = Self::hold_remote_signer(
            &signer_did,
            defra_core::signing::SigningConfig {
                key_type: defra_core::signing::SigningKeyType::BlsAugV1,
                private_key_bytes: vec![],
                public_key_bytes,
                public_key_hex,
                remote_signer: Some(std::sync::Arc::new(client)),
                signing_authorization: None,
            },
        )?;

        tracing::info!(
            signer_did = %signer_did,
            "Orbis remote signer configured"
        );

        Ok(hold)
    }

    /// Registers the Orbis signer under `did` and holds it until the hold is
    /// dropped: each run of the node clears the identity store as it ends,
    /// and only a held signer is still there when a purge starts the next
    /// run (INV_SignerSurvivesRestart in `proofs/tla/StorePurge.tla`).
    #[cfg(feature = "orbis")]
    fn hold_remote_signer(
        did: &str,
        config: defra_core::signing::SigningConfig,
    ) -> Result<defra_core::signing::IdentityHold> {
        defra_core::signing::IdentityHold::new(did, config)
            .map_err(|e| Error::InvalidConfig(format!("Orbis signer setup failed: {}", e)))
    }

    /// Parse `--signer-orbis-identity`, the key used only to authenticate to
    /// the Orbis ring. It is separate from `--identity` because the ring
    /// accepts an EdDSA token while the chain needs a secp256k1 signer.
    #[cfg(feature = "orbis")]
    pub fn parse_orbis_service_identity(
        &self,
    ) -> Result<Option<std::sync::Arc<identity::RawIdentity>>> {
        let Some(hex_key) = self.signer_orbis_identity.as_deref() else {
            return Ok(None);
        };
        let identity = Self::identity_from_hex(hex_key)?;
        tracing::info!("Orbis service identity DID: {}", identity.did()?);
        Ok(Some(std::sync::Arc::new(identity)))
    }

    /// Parse the user identity from the --identity flag.
    ///
    /// The identity flag should contain a hex-encoded private key.
    /// Key type is auto-detected from byte length:
    /// - 64 bytes -> Ed25519
    /// - 32 bytes -> secp256k1
    pub fn parse_user_identity(&self) -> Result<Option<std::sync::Arc<identity::RawIdentity>>> {
        let hex_key = match &self.identity {
            Some(key) => key,
            None => return Ok(None),
        };

        let raw_identity = Self::identity_from_hex(hex_key)?;

        let did = raw_identity.did()?;
        tracing::info!("User identity DID: {}", did);

        Ok(Some(std::sync::Arc::new(raw_identity)))
    }

    /// The Orbis ring authenticates a Sign request with a bearer token and
    /// accepts EdDSA only. `new_token_with_custom_claims` picks the algorithm
    /// from the key type, so a secp256k1 service key presents ES256K and the
    /// ring refuses it. Reject it here rather than letting it surface as
    /// `unknown variant ES256K` from the ring at the first write, long after
    /// the node booted clean.
    ///
    /// `from_flag` says whether the key came from `--signer-orbis-identity`,
    /// because the two ways to get here need different advice: the fallback to
    /// `--identity` needs the flag, while a key already passed to the flag is
    /// almost always a 32-byte ed25519 seed, which [`Self::identity_from_hex`]
    /// reads as secp256k1 by length.
    #[cfg(feature = "orbis")]
    fn require_ed25519_service_key(key_type: crypto::KeyType, from_flag: bool) -> Result<()> {
        if key_type == crypto::KeyType::Ed25519 {
            return Ok(());
        }
        let advice = if from_flag {
            "--signer-orbis-identity must be the 64-byte ed25519 form, seed \
             followed by public key. A 32-byte value is read as secp256k1 by \
             length, which is what happened here."
        } else {
            "Pass one with --signer-orbis-identity. --identity is not usable \
             as the service key when it is secp256k1, because it also signs \
             chain transactions and must stay that type."
        };
        Err(Error::InvalidConfig(format!(
            "--signer-type=orbis needs an ed25519 service key, got {:?}. {}",
            key_type, advice
        )))
    }

    /// Build an identity from an `--identity` value
    /// ([`stored_identity::from_hex`](crate::commands::stored_identity::from_hex)):
    /// a bare hex key is typed by its length, 64 bytes ed25519 (seed + public
    /// key) and 32 secp256k1.
    fn identity_from_hex(hex_key: &str) -> Result<identity::RawIdentity> {
        let key = crate::commands::stored_identity::from_hex(hex_key)?;
        crate::commands::client::raw_identity_from_key_bytes("--identity", &key)
    }

    /// Apply start command flags to config, then check the config they leave
    ///
    /// Returns an error if any flag value fails to parse, or the config fails
    /// [`Config::validate`]: the loader checked the file before the flags
    /// were applied, so a flag's value is checked here.
    pub fn apply_to_config(&self, config: &mut Config) -> Result<()> {
        if let Some(ref peers) = self.peers {
            config.net.peers = peers.clone();
        }
        if let Some(owner) = &self.node_acp_owner {
            config.acp.node_owner = Some(owner.clone());
        }
        if let Some(addr) = self.pinc_bind_addr {
            config.net.pinc_bind_addr = Some(addr);
            config.net_setting_replaced(NetSetting::BindAddr);
        }
        if let Some(port) = self.pinc_bind_port {
            config.net.pinc_bind_port = Some(port);
            config.net_setting_replaced(NetSetting::BindPort);
        }
        if let Some(addrs) = &self.pinc_public_addrs {
            config.net.pinc_public_addrs = addrs.clone();
        }
        if let Some(ref hubs) = self.pinc_hubs {
            config.net.pinc_hubs = hubs.clone();
        }
        if let Some(ref ca) = self.pinc_hub_ca {
            // `Config::load` resolved the file's paths against `rootdir`
            // already; a flag given here is relative to the same directory,
            // and the endpoint reads it from whatever the process's working
            // directory is, so resolve it now.
            config.net.pinc_hub_ca = Some(match ca.is_absolute() {
                true => ca.clone(),
                false => config.rootdir.join(ca),
            });
        }
        if let Some(ref peers) = self.pinc_allowed_peers {
            config.net.pinc_allowed_peers = peers.clone();
            config.net_setting_replaced(NetSetting::Allowlist);
        }
        if let Some(max) = self.pinc_max_connections {
            config.net.pinc_max_connections = max;
        }
        if let Some(retries) = self.max_txn_retries {
            config.datastore.max_txn_retries = retries;
        }
        if let Some(ref store) = self.store {
            config.datastore.store = store.parse()?;
        }
        if let Some(ref profile) = self.store_profile {
            config.datastore.store_profile = profile.parse()?;
        }
        if let Some(size) = self.valuelogfilesize {
            config.datastore.valuelogfilesize = Some(size);
        }
        if let Some(bytes) = self.store_memory_budget {
            config.datastore.memory_budget = Some(bytes);
        }
        if let Some(bytes) = self.store_block_cache_size {
            config.datastore.block_cache_size = Some(bytes);
        }
        if let Some(bytes) = self.store_write_buffer_size {
            config.datastore.write_buffer_size = Some(bytes);
        }
        if let Some(bytes) = self.vector_memory_budget {
            config.datastore.vector_memory_budget = bytes;
        }
        if let Some(no_p2p) = self.no_p2p {
            config.net.p2p_disabled = no_p2p;
        }
        if let Some(ref origins) = self.allowed_origins {
            config.api.allowed_origins = origins.clone();
        }
        if let Some(ref path) = self.pubkeypath {
            config.api.pubkey_path = path.clone();
        }
        if let Some(ref path) = self.privkeypath {
            config.api.privkey_path = path.clone();
        }
        if let Some(no_enc) = self.no_encryption {
            config.datastore.no_encryption = no_enc;
        }
        if let Some(no_sign) = self.no_signing {
            config.datastore.no_signing = no_sign;
        }
        if let Some(ref key_type) = self.default_key_type {
            config.datastore.default_key_type = key_type.clone();
        }
        if let Some(no_se) = self.no_searchable_encryption {
            config.datastore.no_searchable_encryption = no_se;
        }
        if let Some(at_rest) = self.at_rest_encryption {
            config.datastore.at_rest_encryption = at_rest;
        }
        if let Some(ref intervals) = self.replicator_retry_intervals {
            config.replicator_retry_intervals = intervals.clone();
        }
        if let Some(burst) = self.p2p_rate_limit_burst {
            config.net.p2p_rate_limit_burst = burst;
        }
        if let Some(rate) = self.p2p_rate_limit_rate {
            config.net.p2p_rate_limit_rate = rate;
        }
        if let Some(max) = self.p2p_max_doc_sync_request_doc_ids {
            config.net.p2p_max_doc_sync_request_doc_ids = max;
        }
        if let Some(max) = self.p2p_max_pending_dags {
            config.net.p2p_max_pending_dags = max;
        }
        if let Some(max) = self.p2p_max_concurrent_dag_fetches {
            config.net.p2p_max_concurrent_dag_fetches = max;
        }
        if let Some(max) = self.p2p_max_active_car_serves {
            config.net.p2p_max_active_car_serves = max;
        }
        if let Some(max) = self.p2p_max_active_completions {
            config.net.p2p_max_active_completions = max;
        }
        if let Some(secs) = self.p2p_pending_dag_ttl_secs {
            config.net.p2p_pending_dag_ttl_secs = secs;
        }
        if let Some(rebroadcast) = self.p2p_rebroadcast_on_merge {
            config.net.p2p_rebroadcast_on_merge = rebroadcast;
        }
        if let Some(capacity) = self.p2p_push_queue_capacity {
            config.net.p2p_push_queue_capacity = capacity;
        }
        if let Some(capacity) = self.p2p_push_queue_byte_capacity {
            config.net.p2p_push_queue_byte_capacity = capacity;
        }
        if let Some(cap) = self.p2p_max_active_pushes_per_peer {
            config.net.p2p_max_active_pushes_per_peer = cap;
        }
        if let Some(limit) = self.p2p_rpc_max_calls_per_peer {
            config.net.p2p_rpc_max_calls_per_peer = limit;
        }
        if let Some(limit) = self.p2p_rpc_max_streams_per_peer {
            config.net.p2p_rpc_max_streams_per_peer = limit;
        }
        if let Some(limit) = self.p2p_rpc_max_transactions_per_peer {
            config.net.p2p_rpc_max_transactions_per_peer = limit;
        }
        if let Some(limit) = self.p2p_rpc_max_signing_per_peer {
            config.net.p2p_rpc_max_signing_per_peer = limit;
        }
        if let Some(limit) = self.p2p_rpc_max_backups_per_peer {
            config.net.p2p_rpc_max_backups_per_peer = limit;
        }
        if let Some(limit) = self.p2p_rpc_max_list_items {
            config.net.p2p_rpc_max_list_items = limit;
        }
        if let Some(ref durability) = self.durability {
            config.datastore.durability = match durability.as_str() {
                "immediate" => DurabilityMode::Immediate,
                "eventual" => DurabilityMode::Eventual,
                other => {
                    return Err(Error::InvalidConfig(format!(
                        "invalid durability mode '{}': expected 'immediate' or 'eventual'",
                        other
                    )));
                }
            };
        }
        if let Some(size) = self.max_body_size {
            config.api.max_body_size = size;
        }
        if let Some(size) = self.max_schema_size {
            config.api.max_schema_size = size;
        }
        if let Some(size) = self.max_backup_size {
            config.api.max_backup_size = size;
        }
        if let Some(timeout) = self.request_timeout {
            config.api.request_timeout = timeout;
        }
        if let Some(timeout) = self.commit_timeout_ms {
            config.api.commit_timeout_ms = timeout;
        }
        if let Some(max) = self.max_concurrent_requests {
            config.api.max_concurrent_requests = max;
        }
        if let Some(depth) = self.max_merge_depth {
            config.datastore.max_merge_depth = depth;
        }
        if let Some(timeout) = self.query_timeout {
            config.api.query_timeout = timeout;
        }
        if let Some(off) = self.no_compiled_queries {
            config.api.compiled_queries = !off;
        }
        if let Some(off) = self.no_compiled_query_sharing {
            config.api.compiled_query_sharing = !off;
        }
        if let Some(bytes) = self.compiled_query_cache_bytes {
            config.api.compiled_query_cache_bytes = bytes;
        }
        if let Some(timeout) = self.transaction_idle_timeout {
            config.api.transaction_idle_timeout = timeout;
        }
        if let Some(interval) = self.transaction_cleanup_interval {
            config.api.transaction_cleanup_interval = interval;
        }
        if let Some(depth) = self.query_max_depth {
            config.api.query_max_depth = depth;
        }
        if let Some(width) = self.query_max_width {
            config.api.query_max_width = width;
        }
        if let Some(depth) = self.query_max_filter_depth {
            config.api.query_max_filter_depth = depth;
        }
        if let Some(nesting) = self.query_max_fragment_nesting {
            config.api.query_max_fragment_nesting = nesting;
        }
        if let Some(rows) = self.query_max_join_rows {
            config.api.query_max_join_rows = rows;
        }
        #[cfg(feature = "postgres")]
        if let Some(ref addr) = self.pg_address {
            config.api.pg_address = addr.clone();
        }
        #[cfg(feature = "postgres")]
        if let Some(require) = self.pg_require_tls {
            config.api.pg_require_tls = require;
        }
        #[cfg(feature = "postgres")]
        if let Some(bytes) = self.pg_join_memory_bytes {
            config.api.pg_join_memory_bytes = bytes;
        }
        if let Some(timeout) = self.acp_request_timeout {
            config.acp.request_timeout = timeout;
        }
        if let Some(timeout) = self.acp_receipt_timeout {
            config.acp.receipt_timeout = timeout;
        }
        if let Some(ref url) = self.embedding_url {
            config.embedding.url = url.clone();
        }
        if let Some(ref model) = self.embedding_model {
            config.embedding.model = model.clone();
        }
        if let Some(ref api_key_env) = self.embedding_api_key_env {
            config.embedding.api_key_env = api_key_env.clone();
        }
        config.validate()?;
        // The datastore is validated here, past the flags, so an override can fix it.
        config.datastore.validate()?;
        config.datastore.store_options()?;
        config.retry_schedule()?;
        config.signs_blocks()?;
        Ok(())
    }
}

/// The PIV slot a YubiKey-backed `start` takes its node ACP owner from.
///
/// The owner is the card's identity, so the flag must name the slot: there is
/// no default slot an operator could be surprised by.
fn yubikey_owner_slot(identity: Option<&str>) -> Result<&str> {
    identity.ok_or_else(|| {
        Error::InvalidIdentity("YubiKey startup requires --identity 9a or --identity 9c".into())
    })
}

/// Refuse a card-owned node that also selects Vera document ACP.
///
/// Vera signs its submissions with an inline secp256k1 key, which a card
/// identity never supplies, so the combination has no meaning.
fn refuse_vera_for_a_card_owner(card_owner: Option<&identity::Did>, vera: bool) -> Result<()> {
    if card_owner.is_some() && vera {
        return Err(Error::InvalidConfig(
            "YubiKey identities can own node ACP, but Vera document ACP requires an inline secp256k1 --identity".into(),
        ));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `--pinc-hub-ca` reaches the pinc endpoint the start path builds: a
    /// node naming a self-signed `wss://` hub must dial with the CA trusted.
    /// The embedder path copies it in `pinc_runtime`, and this is the CLI's.
    #[test]
    fn the_hub_ca_flag_reaches_the_pinc_endpoint() {
        let mut config = Config::default();
        config.net.pinc_hub_ca = Some(std::path::PathBuf::from("/srv/node/certs/hub.pem"));
        let endpoint = Node::pinc_endpoint_config(
            &config,
            defra_pinc::PeerSeeds::from_arrays([7u8; 32], [8u8; 32]),
            std::net::SocketAddr::from(([127, 0, 0, 1], 0)),
            None,
        );
        assert_eq!(
            endpoint.hub_ca,
            Some(std::path::PathBuf::from("/srv/node/certs/hub.pem")),
            "a `wss://` hub's CA must reach the endpoint, or the handshake fails"
        );
    }

    const SECP256K1_KEY: &str = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";

    #[cfg(feature = "orbis")]
    #[test]
    fn the_orbis_signer_outlives_the_identity_clear_between_runs() {
        let did = "did:key:orbis-signer-across-purge";
        let config = defra_core::signing::SigningConfig {
            key_type: defra_core::signing::SigningKeyType::BlsAugV1,
            private_key_bytes: vec![],
            public_key_bytes: vec![1, 2, 3],
            public_key_hex: "010203".into(),
            remote_signer: None,
            signing_authorization: None,
        };
        let _hold = StartArgs::hold_remote_signer(did, config).unwrap();
        // What `run_until` does at the end of every run, a purge's included.
        defra_core::signing::clear_identity_store();
        assert!(
            defra_core::signing::get_identity(did).is_some(),
            "the restarted node must still find the Orbis signer"
        );
    }

    /// 64 bytes: seed followed by public key, the layout DefraDB stores an
    /// ed25519 private key in. RFC 8032 test vector 1, so the public half
    /// really is the seed's public key; the loader checks that.
    const ED25519_KEY: &str = concat!(
        "9d61b19deffd5a60ba844af492ec2cc44449c5697b326919703bac031cae7f60",
        "d75a980182b10ab7d54bfed3c964073a0ee172f3daa62325af021a68f707511a"
    );

    #[test]
    fn identity_key_type_follows_the_key_length() {
        let secp = StartArgs::identity_from_hex(SECP256K1_KEY).expect("secp256k1 identity");
        assert_eq!(secp.key_type(), crypto::KeyType::Secp256k1);

        let ed = StartArgs::identity_from_hex(ED25519_KEY).expect("ed25519 identity");
        assert_eq!(ed.key_type(), crypto::KeyType::Ed25519);
    }

    #[test]
    fn identity_from_hex_accepts_a_0x_prefix() {
        let prefixed = format!("0x{}", SECP256K1_KEY);
        assert_eq!(
            StartArgs::identity_from_hex(&prefixed)
                .expect("prefixed")
                .did()
                .expect("did"),
            StartArgs::identity_from_hex(SECP256K1_KEY)
                .expect("bare")
                .did()
                .expect("did"),
            "the 0x prefix must not change the identity"
        );
    }

    #[test]
    fn identity_from_hex_rejects_other_lengths() {
        let err = StartArgs::identity_from_hex("00112233").expect_err("8 bytes is neither");
        assert!(
            format!("{err}").contains("invalid key length"),
            "unexpected error: {err}"
        );
    }

    #[cfg(feature = "orbis")]
    #[test]
    fn an_ed25519_service_key_is_accepted() {
        for from_flag in [true, false] {
            StartArgs::require_ed25519_service_key(crypto::KeyType::Ed25519, from_flag)
                .expect("ed25519 is what the ring accepts");
        }
    }

    #[cfg(feature = "orbis")]
    #[test]
    fn a_non_ed25519_service_key_is_refused_before_the_ring_sees_it() {
        for key_type in [crypto::KeyType::Secp256k1, crypto::KeyType::Secp256r1] {
            for from_flag in [true, false] {
                let err = StartArgs::require_ed25519_service_key(key_type, from_flag)
                    .expect_err("the ring accepts EdDSA only");
                let message = format!("{err}");
                assert!(
                    message.contains("--signer-orbis-identity"),
                    "the error must name the flag that fixes it: {message}"
                );
                assert!(
                    message.contains(&format!("{key_type:?}")),
                    "the error must name the key type it got: {message}"
                );
            }
        }
    }

    /// A raw 32-byte ed25519 seed is read as secp256k1 by length, so the error
    /// for a key that came from the flag has to say which form to pass.
    #[cfg(feature = "orbis")]
    #[test]
    fn a_seed_passed_to_the_flag_is_told_it_needs_the_64_byte_form() {
        let seed = StartArgs::identity_from_hex(SECP256K1_KEY).expect("32 bytes parses");
        assert_eq!(
            seed.key_type(),
            crypto::KeyType::Secp256k1,
            "a 32-byte value is secp256k1 by length, which is the trap"
        );
        let err = StartArgs::require_ed25519_service_key(seed.key_type(), true)
            .expect_err("a seed is not the ed25519 form the ring needs");
        let message = format!("{err}");
        assert!(
            message.contains("64-byte"),
            "the error must name the form to pass: {message}"
        );
    }

    #[test]
    #[mantra_macros::req_test("defra.identity.yubikey.owner")]
    fn a_card_owner_needs_its_slot_and_cannot_also_select_vera() {
        // The flag names the owner's slot; without it there is no identity to
        // own the node, and the refusal comes before any keyring is opened.
        assert_eq!(
            yubikey_owner_slot(None).unwrap_err().to_string(),
            "invalid identity: YubiKey startup requires --identity 9a or --identity 9c"
        );
        assert_eq!(yubikey_owner_slot(Some("9c")).unwrap(), "9c");
        let owner = identity::RawIdentity::from_private_key(crypto::generate_secp256r1().unwrap())
            .unwrap()
            .did()
            .unwrap();
        // Vera delegates with an inline secp256k1 key a card never supplies.
        assert_eq!(
            refuse_vera_for_a_card_owner(Some(&owner), true).unwrap_err().to_string(),
            "invalid config: YubiKey identities can own node ACP, but Vera document ACP requires an inline secp256k1 --identity"
        );
        refuse_vera_for_a_card_owner(Some(&owner), false).unwrap();
        refuse_vera_for_a_card_owner(None, true).unwrap();
    }
}
