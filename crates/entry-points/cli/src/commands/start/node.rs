//! Node struct and constructor

use std::sync::Arc;

use nuclei::sync::mpsc;
use tracing::{info, warn};

use crate::config::{Config, DatastoreType};
use crate::error::Result;

/// Tracks the P2P peer for graceful shutdown.
pub(super) struct P2PTasks {
    pub(super) peer: defra_p2p_adapter::PincPeerShutdown,
}

/// Servers and background tasks produced by store/server initialization.
pub(super) struct ServerSetup {
    /// Closed last but for the compiled queries: it stops the worker pool, then closes the store.
    pub database: Arc<db::DB>,
    pub p2p_tasks: Option<P2PTasks>,
    /// Stopped once in-flight requests have drained.
    pub compiled_queries: Option<db::compiled_queries::CompiledQueries>,
    /// Shares compiled query shapes with peers; stopped with the compiled queries.
    pub compiled_query_sharing: Option<edge::Service>,
    pub downsample_task: Option<db::Background>,
    pub vector_rebuild_task: Option<db::Background>,
    pub piece_sweep_task: Option<db::Background>,
    pub compaction_task: Option<db::Background>,
    pub deferred_index_task: Option<db::Background>,
    /// Reclaims the tree nodes no live root names.
    pub tree_reclaim_task: Option<db::Background>,
    #[cfg(feature = "vera")]
    pub refused_create_cleanup: Option<db::Background>,
    pub txn_cleanup_task: Option<db::Background>,
    /// Redrives registrations and submits relationship changes owed to remote ACP.
    pub owed_drainer: Option<workers::Background>,
    pub http_server: defra_http::Server,
    pub http_scope: edge::Scope,
    #[cfg(feature = "postgres")]
    pub pg_server: Option<pg_compat::PgServer>,
    #[cfg(feature = "postgres")]
    pub pg_scope: edge::Scope,
    /// The Vera node started for document ACP.
    #[cfg(feature = "embedded-vera")]
    pub embedded_vera: Option<vera_embedded::HostedNode>,
}

/// DefraDB Node
/// Node manages the DefraDB server lifecycle.
#[doc(hidden)]
pub struct Node {
    pub(super) config: Config,
    /// The database, whose close stops the worker pool and then the store.
    pub(super) database: Arc<db::DB>,
    pub(super) p2p_tasks: Option<P2PTasks>,
    pub(super) compiled_queries: Option<db::compiled_queries::CompiledQueries>,
    pub(super) compiled_query_sharing: Option<edge::Service>,
    pub(super) downsample_task: Option<db::Background>,
    pub(super) vector_rebuild_task: Option<db::Background>,
    pub(super) piece_sweep_task: Option<db::Background>,
    pub(super) compaction_task: Option<db::Background>,
    pub(super) deferred_index_task: Option<db::Background>,
    pub(super) tree_reclaim_task: Option<db::Background>,
    #[cfg(feature = "vera")]
    pub(super) refused_create_cleanup: Option<db::Background>,
    pub(super) txn_cleanup_task: Option<db::Background>,
    /// Redrives registrations and submits relationship changes owed to remote ACP.
    pub(super) owed_drainer: Option<workers::Background>,
    pub(super) http_server: Option<defra_http::Server>,
    /// A listener the caller bound for the HTTP server, served in place of
    /// binding the configured address.
    pub(super) http_listener: Option<std::net::TcpListener>,
    /// Where the HTTP server's work runs, drained at shutdown.
    pub(super) http_scope: edge::Scope,
    /// Where the PostgreSQL server's work runs, drained at shutdown.
    #[cfg(feature = "postgres")]
    pub(super) pg_scope: edge::Scope,
    /// The Vera node this process runs for document ACP, stopped at shutdown
    /// once nothing asks it for a decision any more.
    #[cfg(feature = "embedded-vera")]
    pub(super) embedded_vera: Option<vera_embedded::HostedNode>,
    #[cfg(feature = "postgres")]
    pub(super) pg_server: Option<pg_compat::PgServer>,
    /// Shutdown signal sender (for tests)
    #[doc(hidden)]
    pub shutdown_tx: mpsc::Sender<()>,
    pub(super) shutdown_rx: mpsc::Receiver<()>,
    /// User identity from --identity flag (for ACP authentication).
    /// Stored for future use in request context injection.
    #[allow(dead_code)]
    user_identity: Option<std::sync::Arc<identity::RawIdentity>>,
    /// Takes `POST /purge` to the run loop.
    pub(super) purge: Arc<super::purge::CliPurge>,
    /// What a purge wipes once the node has closed.
    pub(super) wipe_target: storage::WipeTarget,
    /// The network runtime the node's servers and listeners run on.
    #[cfg_attr(not(feature = "postgres"), allow(dead_code))]
    pub(super) edge: edge::Edge,
}

impl Node {
    /// Serve HTTP on `listener`, already bound by the caller, instead of
    /// binding the configured address.
    ///
    /// Binding first is the only way to serve on an ephemeral port (bind
    /// port 0) and know which one it is: choosing a free port, releasing it
    /// and handing over the address leaves a window in which another process
    /// can take it. Matches defra-node's `HttpConfig::with_listener`.
    #[doc(hidden)]
    pub fn with_http_listener(mut self, listener: std::net::TcpListener) -> Self {
        self.http_listener = Some(listener);
        self
    }

    /// Load the keyring `encryption-key`. Writable startup may generate and
    /// persist a 32-byte key on first use; diagnostics require an existing key.
    ///
    /// Errors if the keyring is disabled or the stored key is not 32 bytes.
    pub(super) fn load_encryption_key(config: &Config, create: bool) -> Result<[u8; 32]> {
        use crate::error::Error;
        use keyring::ENCRYPTION_KEY;

        if config.keyring.disabled {
            return Err(Error::Keyring(
                "at-rest encryption requires a keyring, but the keyring is disabled".into(),
            ));
        }

        let kr = crate::commands::open_keyring(config)?;
        let key_bytes: Vec<u8> = match kr.get(ENCRYPTION_KEY) {
            Ok(bytes) => bytes.to_vec(),
            Err(keyring::Error::NotFound(_)) if create => {
                info!("Generating new at-rest encryption key");
                let generated = crypto::generate_aes256().map_err(|e| {
                    Error::Keyring(format!("failed to generate encryption key: {}", e))
                })?;
                create_or_load(kr.as_ref(), ENCRYPTION_KEY, generated)?
            }
            Err(e) => return Err(Error::Keyring(e.to_string())),
        };

        super::at_rest_key::aes_key(ENCRYPTION_KEY, &key_bytes)
    }

    /// Load the keyring `searchable-encryption-key`, generating and persisting
    /// a new 32-byte AES-256 key on first use (Go's
    /// `getOrCreateSearchableEncryptionKey`, cli/start.go).
    ///
    /// Returns `Ok(None)` when SE is disabled (`--no-searchable-encryption`) or
    /// the keyring is disabled (`--no-keyring`) -- mirrors Go, which only loads
    /// the key when a keyring exists and SE is not disabled.
    fn load_or_create_searchable_encryption_key(config: &Config) -> Result<Option<[u8; 32]>> {
        use crate::error::Error;
        use keyring::SEARCHABLE_ENCRYPTION_KEY;

        if config.datastore.no_searchable_encryption || config.keyring.disabled {
            return Ok(None);
        }

        let kr = crate::commands::open_keyring(config)?;
        let key_bytes: Vec<u8> = match kr.get(SEARCHABLE_ENCRYPTION_KEY) {
            Ok(bytes) => bytes.to_vec(),
            Err(keyring::Error::NotFound(_)) => {
                info!("Generating new searchable encryption key");
                let generated = crypto::generate_aes256().map_err(|e| {
                    Error::Keyring(format!(
                        "failed to generate searchable encryption key: {}",
                        e
                    ))
                })?;
                create_or_load(kr.as_ref(), SEARCHABLE_ENCRYPTION_KEY, generated)?
            }
            Err(e) => return Err(Error::Keyring(e.to_string())),
        };

        super::at_rest_key::aes_key(SEARCHABLE_ENCRYPTION_KEY, &key_bytes).map(Some)
    }

    /// The keyring's previous at-rest keys, kept after a key rotation so the
    /// files they sealed stay readable. None when the keyring has none.
    fn load_previous_encryption_keys(config: &Config) -> Result<Vec<[u8; 32]>> {
        use crate::error::Error;
        use keyring::PREVIOUS_ENCRYPTION_KEYS;

        let kr = crate::commands::open_keyring(config)?;
        let bytes = match kr.get(PREVIOUS_ENCRYPTION_KEYS) {
            Ok(bytes) => bytes,
            Err(keyring::Error::NotFound(_)) => return Ok(Vec::new()),
            Err(e) => return Err(Error::Keyring(e.to_string())),
        };
        super::at_rest_key::previous_keys(PREVIOUS_ENCRYPTION_KEYS, &bytes)
    }

    /// Resolve encryption before opening the engine. Diagnostics never create keys.
    pub(crate) fn encryption_options(
        config: &Config,
        options: storage::RegolithStoreOptions,
        create: bool,
    ) -> Result<storage::RegolithStoreOptions> {
        if !config.datastore.at_rest_encryption {
            return Ok(options);
        }
        let current = Self::load_encryption_key(config, create)?;
        let previous = Self::load_previous_encryption_keys(config)?;
        options
            .with_encryption_keys(current, previous)
            .map_err(|e| crate::error::Error::Keyring(e.to_string()))
    }

    /// Build ACP and database services over the same engine-encrypted store.
    #[allow(clippy::too_many_arguments)]
    async fn init_persistent_store_and_server(
        store: Arc<storage::DynStore>,
        config: &Config,
        peer_seed: Option<defra_pinc::PeerSeeds>,
        user_identity: Option<std::sync::Arc<identity::RawIdentity>>,
        node_identity: Option<Arc<identity::RawIdentity>>,
        hardware_owner: Option<&identity::Did>,
        se_key: Option<[u8; 32]>,
        store_backups: Arc<storage::StoreBackups>,
        pool: &workers::Pool,
        edge: &edge::Edge,
    ) -> Result<ServerSetup> {
        info!("Using unified ACP store (namespace isolated in main database)");
        let acp_store: Arc<dyn acp::AcpStore> =
            Arc::new(acp::PersistentAcpStore::from_store(store.clone()));
        let zanzibar_store: Arc<dyn acp::ZanzibarStore> =
            Arc::new(acp::PersistentZanzibarStore::from_store(store.clone()));
        Self::init_store_and_server(
            store,
            config,
            peer_seed,
            user_identity,
            acp_store,
            zanzibar_store,
            node_identity,
            hardware_owner,
            se_key,
            store_backups,
            pool,
            edge,
        )
        .await
    }

    /// The worker pool the node's data path runs on, from the config's
    /// `workers` section: each worker polls its regolith queues, and the
    /// edge's timer runs the stuck-poll monitor.
    fn start_pool(config: &Config, edge: &edge::Edge) -> Result<workers::Pool> {
        storage::start_pool(config.workers.pool_config()?, Some(edge.pool_monitor())).map_err(
            |error| {
                crate::error::Error::InvalidConfig(format!(
                    "the worker pool did not start: {error}"
                ))
            },
        )
    }

    /// Create a new node, serving on the network runtime `edge`.
    #[doc(hidden)]
    pub async fn new(
        config: Config,
        user_identity: Option<Arc<identity::RawIdentity>>,
        edge: edge::Edge,
    ) -> Result<Self> {
        Self::new_with_owner(config, user_identity, None, edge).await
    }

    pub(super) async fn new_with_owner(
        mut config: Config,
        user_identity: Option<Arc<identity::RawIdentity>>,
        hardware_owner: Option<identity::Did>,
        edge: edge::Edge,
    ) -> Result<Self> {
        config.discover_api_certificates();
        config.api.validate()?;
        #[cfg(feature = "postgres")]
        config.api.validate_pg_tls()?;
        #[cfg(feature = "vera")]
        super::server_acp::require_vera_identity_key(&config, user_identity.as_deref())?;
        // Reject invalid TLS before starting stores or background tasks.
        let tls = if config.api.tls_enabled() {
            Some(
                defra_http::TlsConfig::from_pem_file(
                    &config.api.pubkey_path,
                    &config.api.privkey_path,
                    &edge,
                )
                .await
                .map_err(|e| crate::error::Error::InvalidConfig(format!("HTTP TLS: {e}")))?,
            )
        } else {
            None
        };

        info!("Initializing DefraDB node");
        info!("Root directory: {}", config.rootdir.display());
        info!("Data directory: {}", config.data_path().display());

        let node_identity = super::node_identity::resolve(&config, user_identity.clone())?;
        let peer_seed = if !config.net.p2p_disabled && !config.keyring.disabled {
            Some(Self::init_peer_key(&config)?)
        } else {
            None
        };

        // Load the cluster-shared searchable-encryption key from the keyring
        // (Go's getOrCreateSearchableEncryptionKey). `None` when SE or the
        // keyring is disabled. Fed into the P2P broadcast/merge SE path so a
        // `defradb start` node produces and verifies SE artifacts.
        let se_key = Self::load_or_create_searchable_encryption_key(&config)?;
        if se_key.is_some() {
            info!("Searchable encryption key loaded from keyring");
        }

        if let Some(message) =
            valuelogfilesize_warning(config.datastore.store, config.datastore.valuelogfilesize)
        {
            warn!("{message}");
        }

        // The data path's worker pool comes before the store, which places
        // its compaction threads by the pool's plan.
        let pool = Self::start_pool(&config, &edge)?;

        // Initialize storage, database, and set up P2P and HTTP server
        let mut servers = match config.datastore.store {
            DatastoreType::Memory => {
                info!("Using in-memory datastore");
                let options = Self::encryption_options(
                    &config,
                    store_open_options(&config)?.placed_on(&pool),
                    true,
                )?;
                let backend = storage::RegolithStore::open_with_options("memory", options)?;
                let backups = Arc::new(storage::StoreBackups::in_memory());
                let store = storage::DynStore::new(Arc::new(backend));
                let store = Arc::new(store);
                let acp_store: Arc<dyn acp::AcpStore> =
                    Arc::new(acp::PersistentAcpStore::from_store(store.clone()));
                let zanzibar_store: Arc<dyn acp::ZanzibarStore> =
                    Arc::new(acp::PersistentZanzibarStore::from_store(store.clone()));

                Self::init_store_and_server(
                    store,
                    &config,
                    peer_seed,
                    user_identity.clone(),
                    acp_store,
                    zanzibar_store,
                    node_identity.clone(),
                    hardware_owner.as_ref(),
                    se_key,
                    backups,
                    &pool,
                    &edge,
                )
                .await?
            }
            DatastoreType::Regolith => {
                info!(
                    "Using regolith datastore at {}",
                    config.data_path().display()
                );
                let backend = storage::RegolithStore::open_with_options(
                    config.data_path(),
                    Self::encryption_options(
                        &config,
                        store_open_options(&config)?.placed_on(&pool),
                        true,
                    )?,
                )?;
                let backups = Arc::new(storage::StoreBackups::on_disk(
                    &backend,
                    config.backup_path(),
                )?);
                let store = storage::DynStore::new(Arc::new(backend));
                Self::init_persistent_store_and_server(
                    Arc::new(store),
                    &config,
                    peer_seed,
                    user_identity.clone(),
                    node_identity.clone(),
                    hardware_owner.as_ref(),
                    se_key,
                    backups,
                    &pool,
                    &edge,
                )
                .await?
            }
        };

        if let Some(tls) = tls {
            servers.http_server = servers.http_server.with_tls(tls);
        }

        let (shutdown_tx, shutdown_rx) = mpsc::channel(1);
        let wipe_target = super::purge::wipe_target(&config)?;
        let purge = Arc::new(super::purge::CliPurge::new(
            shutdown_tx.clone(),
            config.development,
        ));
        servers.http_server = servers.http_server.with_purge_arc(purge.clone());

        Ok(Self {
            purge,
            wipe_target,
            config,
            database: servers.database,
            p2p_tasks: servers.p2p_tasks,
            compiled_queries: servers.compiled_queries,
            compiled_query_sharing: servers.compiled_query_sharing,
            downsample_task: servers.downsample_task,
            vector_rebuild_task: servers.vector_rebuild_task,
            piece_sweep_task: servers.piece_sweep_task,
            compaction_task: servers.compaction_task,
            deferred_index_task: servers.deferred_index_task,
            tree_reclaim_task: servers.tree_reclaim_task,
            #[cfg(feature = "vera")]
            refused_create_cleanup: servers.refused_create_cleanup,
            txn_cleanup_task: servers.txn_cleanup_task,
            owed_drainer: servers.owed_drainer,
            http_server: Some(servers.http_server),
            http_listener: None,
            http_scope: servers.http_scope,
            #[cfg(feature = "postgres")]
            pg_scope: servers.pg_scope,
            #[cfg(feature = "embedded-vera")]
            embedded_vera: servers.embedded_vera,
            #[cfg(feature = "postgres")]
            pg_server: servers.pg_server,
            shutdown_tx,
            shutdown_rx,
            user_identity,
            edge,
        })
    }
}

/// The options `defradb start` opens its store with: the memory preset with
/// the tuning over it for `store: memory`, [`regolith_options`] on disk.
pub(crate) fn store_open_options(config: &Config) -> Result<storage::RegolithStoreOptions> {
    match config.datastore.store {
        DatastoreType::Memory => config.datastore.store_options(),
        DatastoreType::Regolith => regolith_options(config),
    }
}

/// Options for the regolith store, with the value-log-file-size flag
/// applied when the operator set it.
///
/// Go wires `--valuelogfilesize` to Badger's `ValueLogFileSize`. regolith's
/// nearest equivalent is the compaction output target, so that is where it
/// lands.
pub(crate) fn regolith_options(config: &Config) -> Result<storage::RegolithStoreOptions> {
    let mut opts = config
        .datastore
        .store_tuning()
        .options_for_profile(config.datastore.store_profile.into())
        .map_err(|error| crate::error::Error::InvalidConfig(error.to_string()))?
        .with_durability(config.datastore.durability);
    if let Some(bytes) = config.datastore.valuelogfilesize {
        opts.engine = opts.engine.target_file_size(bytes);
    }
    Ok(opts)
}

/// Stores `generated` under `name` unless a key is already there, and returns
/// the key the keyring then holds: `generated`, or the one another process
/// (the wizard, another start) stored first, which is never replaced.
/// The embedding credential, from the environment variable the config
/// names: a warning when the variable is named, requested by a URL or a
/// model, and missing or not UTF-8, since requests then carry no credential.
pub(crate) fn embedding_api_key(config: &Config) -> String {
    if config.embedding.api_key_env.is_empty() {
        return String::new();
    }
    match std::env::var(&config.embedding.api_key_env) {
        Ok(value) => value,
        Err(std::env::VarError::NotPresent) => {
            if !config.embedding.url.is_empty() || !config.embedding.model.is_empty() {
                warn!(
                    env_var = %config.embedding.api_key_env,
                    "embedding API key env var is not set; requests will be sent without Authorization header"
                );
            }
            String::new()
        }
        Err(std::env::VarError::NotUnicode(_)) => {
            warn!(
                env_var = %config.embedding.api_key_env,
                "embedding API key env var is not valid Unicode; requests will be sent without Authorization header"
            );
            String::new()
        }
    }
}

fn create_or_load(
    keyring: &dyn keyring::Keyring,
    name: &str,
    generated: Vec<u8>,
) -> Result<Vec<u8>> {
    use crate::error::Error;

    match keyring.create(name, &generated) {
        Ok(()) => Ok(generated),
        Err(keyring::Error::AlreadyExists(_)) => keyring
            .get(name)
            .map(|stored| stored.to_vec())
            .map_err(|e| Error::Keyring(e.to_string())),
        Err(e) => Err(Error::Keyring(e.to_string())),
    }
}

/// Message to log when the flag was set but cannot be honoured. Accepting
/// an option and silently doing nothing is the defect this exists to
/// close, so the no-op is announced rather than hidden.
fn valuelogfilesize_warning(store: DatastoreType, value: Option<u64>) -> Option<String> {
    match value {
        Some(bytes) if store == DatastoreType::Memory => Some(format!(
            "--valuelogfilesize={bytes} has no effect on an in-memory datastore \
             and is being ignored; it sets the on-disk compaction target"
        )),
        _ => None,
    }
}

#[cfg(test)]
mod valuelogfilesize_tests {
    use super::*;

    fn config_with(store: DatastoreType, size: Option<u64>) -> Config {
        let mut config = Config::default();
        config.datastore.store = store;
        config.datastore.valuelogfilesize = size;
        config
    }

    #[test]
    fn an_ignored_flag_is_reported_rather_than_silently_dropped() {
        assert!(
            valuelogfilesize_warning(DatastoreType::Memory, Some(1 << 20)).is_some(),
            "silently ignoring the flag reproduces the defect being fixed"
        );
    }

    #[test]
    fn no_warning_when_the_store_honours_it() {
        assert!(valuelogfilesize_warning(DatastoreType::Regolith, Some(1 << 20)).is_none());
    }

    /// The wiring the issue was about: the value must reach the engine's
    /// options, not merely land in the config struct.
    #[test]
    fn an_explicitly_set_value_reaches_the_engine() {
        let opts =
            regolith_options(&config_with(DatastoreType::Regolith, Some(4 * 1024 * 1024))).unwrap();
        assert_eq!(opts.engine.get_target_file_size(), 4 * 1024 * 1024);
    }

    /// An unset flag must leave the profile's own value alone. Asserted
    /// against that value rather than a constant, so this does not break
    /// when regolith retunes.
    #[test]
    fn an_unset_flag_keeps_the_profile_default() {
        let expected = storage::RegolithStoreOptions::default()
            .engine
            .get_target_file_size();
        let opts = regolith_options(&config_with(DatastoreType::Regolith, None)).unwrap();
        assert_eq!(opts.engine.get_target_file_size(), expected);
    }
}

#[cfg(test)]
mod store_tuning_tests {
    use super::*;

    /// The tuning a config names reaches the options the store opens with,
    /// on disk and in memory.
    #[test]
    fn configured_tuning_reaches_the_store_options() {
        let mut config = Config::default();
        config.datastore.memory_budget = Some(64 * 1024 * 1024);
        config.datastore.block_cache_size = Some(8 * 1024 * 1024);
        config.datastore.write_buffer_size = Some(2 * 1024 * 1024);

        let on_disk = store_open_options(&config).unwrap();
        assert_eq!(on_disk.engine.get_block_cache_size(), 8 * 1024 * 1024);
        assert_eq!(on_disk.engine.get_write_buffer_size(), 2 * 1024 * 1024);
        assert_eq!(on_disk.engine.get_max_write_buffer_number(), 2);

        config.datastore.store = DatastoreType::Memory;
        let in_memory = store_open_options(&config).unwrap();
        assert_eq!(in_memory.engine.get_block_cache_size(), 8 * 1024 * 1024);
        assert_eq!(in_memory.engine.get_write_buffer_size(), 2 * 1024 * 1024);
    }

    #[test]
    fn the_profile_reaches_the_on_disk_options() {
        let mut config = Config::default();
        config.datastore.store_profile = crate::config::StoreProfile::Embedded;
        let embedded = storage::RegolithStoreOptions::embedded();
        let opts = regolith_options(&config).unwrap();
        assert_eq!(
            opts.engine.get_write_buffer_size(),
            embedded.engine.get_write_buffer_size()
        );
        assert_eq!(
            opts.engine.get_block_cache_size(),
            embedded.engine.get_block_cache_size()
        );
    }

    #[test]
    fn invalid_tuning_is_reported_as_invalid_config() {
        let mut config = Config::default();
        config.datastore.memory_budget = Some(1);
        let error = regolith_options(&config).unwrap_err();
        assert!(matches!(
            error,
            crate::error::Error::InvalidConfig(message)
                if message.contains("store memory budget 1 bytes is below the minimum")
        ));
    }
}
