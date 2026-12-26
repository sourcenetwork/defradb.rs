//! ACP and NAC initialization helpers for Node startup.

use std::sync::Arc;

use tracing::info;

use super::node::Node;
#[cfg(feature = "vera")]
use crate::config::AcpDocumentType;
use crate::config::Config;
use crate::error::{Error, Result};
use identity::Did;

pub(super) struct DocumentAcpSetup {
    pub(super) document_acp: Arc<dyn acp::DocumentACP>,
    /// The remote ACP gate whose owed changes the node's drainer submits.
    pub(super) owed_gate: Option<Arc<acp::ExternalDocumentAcp>>,
    /// The node's DAC policies, installed on the database.
    pub(super) dac_policies: Arc<db::DacPolicies>,
    /// The Vera node started for document ACP; shutdown stops it.
    #[cfg(feature = "embedded-vera")]
    pub(super) embedded_vera: Option<vera_embedded::HostedNode>,
}

/// Vera signs its submissions with secp256k1. Refuse another identity key
/// before its bytes can be reinterpreted as a secp256k1 private key.
#[cfg(feature = "vera")]
pub(super) fn require_vera_identity_key(
    config: &Config,
    identity: Option<&identity::RawIdentity>,
) -> Result<()> {
    if !config.acp.document_type.is_vera() {
        return Ok(());
    }
    let Some(identity) = identity else {
        return Ok(());
    };
    if identity.identity_key_type() == identity::IdentityKeyType::Secp256k1 {
        return Ok(());
    }
    Err(Error::InvalidConfig(format!(
        "document ACP type {} requires a secp256k1 node identity, got {}",
        config.acp.document_type,
        identity.identity_key_type()
    )))
}

/// The node's NAC: its manager, and whether it is configured, which decides
/// both whether the NAC routes are served and whether the hot paths check it.
pub(super) struct NacSetup {
    pub(super) manager: Arc<dyn db::NacManagerApi>,
    pub(super) adapter: Arc<defra_http::nac_adapter::NacAdapter>,
    /// Enabled by the flag, or by a previous run on this store (disabled
    /// since included).
    pub(super) configured: bool,
}

impl NacSetup {
    /// The manager the hot paths check (DB writes, queries, KMS), or `None`
    /// on a node NAC was never configured on. Such a node serves no NAC
    /// routes, so its NAC stays not configured for the whole run and every
    /// check would allow: skipping it spares each write and query a store
    /// read of the NAC state.
    pub(super) fn enforced(&self) -> Option<Arc<dyn db::NacManagerApi>> {
        self.configured.then(|| Arc::clone(&self.manager))
    }
}

impl Node {
    #[cfg_attr(not(feature = "vera"), allow(unused_variables))]
    #[allow(clippy::too_many_arguments)]
    pub(super) async fn setup_document_acp(
        config: &Config,
        identity_key_bytes: Option<&[u8]>,
        _acp_store: Arc<dyn acp::AcpStore>,
        store: Arc<storage::DynStore>,
        zanzibar_store: Arc<dyn acp::ZanzibarStore>,
        event_bus: Arc<dyn events::Bus>,
        edge: &edge::Edge,
    ) -> Result<DocumentAcpSetup> {
        #[cfg(feature = "vera")]
        if config.acp.document_type == AcpDocumentType::Vera {
            if config.acp.vera_address.is_empty() {
                return Err(Error::InvalidConfig(
                    "vera_address required when document_type is vera".into(),
                ));
            }

            let signer_key_bytes = identity_key_bytes.ok_or_else(|| {
                Error::InvalidConfig(
                    "node identity required for vera.rs ACP (use --identity)".into(),
                )
            })?;
            let tuning = vera_tuning(config);
            let deployment = config.acp.vera_deployment_id.ok_or_else(|| {
                Error::InvalidConfig(
                    "vera_deployment_id is required for native Vera submissions".into(),
                )
            })?;
            let worker = open_vera_worker(config, edge, deployment).await?;
            let provider = Arc::new(
                vera::VeraRsProvider::new(
                    config.acp.vera_address.clone(),
                    &config.acp.vera_consensus_key,
                    vera_genesis(config)?,
                    signer_key_bytes,
                    worker,
                    &tuning,
                    Some(event_bus),
                    edge,
                )
                .await
                .map_err(|e| Error::InvalidConfig(format!("vera.rs provider: {}", e)))?,
            );

            info!("Document ACP configured (vera.rs)");
            return Ok(vera_setup(provider, &tuning, store, zanzibar_store, edge));
        }

        #[cfg(feature = "embedded-vera")]
        if config.acp.document_type == AcpDocumentType::VeraEmbedded {
            return super::server_acp_embedded::setup(
                config,
                identity_key_bytes,
                store,
                zanzibar_store,
                event_bus,
                edge,
            )
            .await;
        }

        info!("Document ACP configured (local)");
        let document_acp = Arc::new(acp::ZanzibarDocumentACP::new(zanzibar_store.clone()));
        Ok(DocumentAcpSetup {
            document_acp,
            owed_gate: None,
            dac_policies: Arc::new(db::DacPolicies::local(zanzibar_store)),
            #[cfg(feature = "embedded-vera")]
            embedded_vera: None,
        })
    }

    /// The node's NAC manager, always built and loaded from the store, as Go
    /// loads it whatever the flags (`db_nac.go`): a node a previous run
    /// enabled NAC on stays enforced when restarted without
    /// `--node-acp-enable`. The flags only enable a store not yet configured,
    /// owned by `--node-acp-owner` or else the `--identity` starting the node.
    pub(super) async fn setup_nac_manager<S>(
        config: &Config,
        hardware_owner: Option<&Did>,
        user_did: Option<&Did>,
        store: Arc<S>,
        pool: Option<&workers::Pool>,
    ) -> Result<NacSetup>
    where
        S: storage::corekv::Store + 'static,
    {
        let enable = config.acp.node_enabled_at_start();
        let mut nac_config = db::NacConfig::new();
        nac_config.dev_mode = config.development;
        if enable {
            nac_config = nac_config.with_enabled();
        }
        let owner = config
            .acp
            .node_owner_did()?
            .or_else(|| hardware_owner.or(user_did).cloned());
        // Bound to the database's store: the collection `owner` tuples this
        // manager writes run in the transaction that creates the collection,
        // and a deciding scan runs in the transaction that clears it.
        let manager: Arc<dyn db::NacManagerApi> = Arc::new(db::NacManager::new_bound(
            Arc::new(acp::PersistentZanzibarStore::from_store(store)),
            nac_config,
        ));
        // NAC's state is read and written on the database's worker pool.
        let on_pool = Arc::clone(&manager);
        let status = workers::run_on(pool, workers::Target::LeastLoaded, move || async move {
            on_pool.initialize(owner.as_ref()).await?;
            Ok::<_, db::Error>(on_pool.status().await)
        })
        .await
        .map_err(|e| Error::InvalidConfig(format!("failed to initialize NAC: {}", e)))?
        .map_err(|e| Error::InvalidConfig(format!("failed to initialize NAC: {}", e)))?;
        // The defra-node predicate: a store never configured gets no NAC
        // routes, so `/acp/node/enable` cannot hand an open node to its first
        // caller.
        let configured = enable || status != acp::nac::NacStatus::NotConfigured;

        Ok(NacSetup {
            adapter: Arc::new(
                defra_http::nac_adapter::NacAdapter::new(Arc::clone(&manager)).placed_on(pool),
            ),
            manager,
            configured,
        })
    }
}

/// Gate a Vera provider with the registrations creates still owe it. The start
/// server redrives those registrations and runs the shared owed-change drainer
/// once the database is ready. Until settled, such a document is readable only
/// by its creator.
#[cfg(feature = "vera")]
fn gate_external_acp(
    provider: Arc<dyn acp::DocumentACP>,
    store: Arc<storage::DynStore>,
) -> Arc<acp::ExternalDocumentAcp> {
    Arc::new(acp::ExternalDocumentAcp::new(provider, store))
}

/// The timeouts and trust period of a vera.rs provider, from the ACP configuration.
#[cfg(feature = "vera")]
pub(super) fn vera_tuning(config: &Config) -> vera::AcpTuning {
    info!(
        request_timeout_s = config.acp.request_timeout,
        receipt_timeout_s = config.acp.receipt_timeout,
        trust_period_s = config.acp.vera_trust_period,
        "Resolved ACP tuning (vera.rs)"
    );
    vera::AcpTuning {
        request_timeout: std::time::Duration::from_secs(config.acp.request_timeout),
        receipt_timeout: std::time::Duration::from_secs(config.acp.receipt_timeout),
        trust_period: std::time::Duration::from_secs(config.acp.vera_trust_period),
        ..vera::AcpTuning::default()
    }
}

/// Where the vera.rs provider takes its deployment's genesis identifier from:
/// `vera_genesis_id`, hexadecimal, or nowhere. Without one the provider
/// refuses every term above 0, so after a switch of the deployment's active
/// device every verified read fails until it is configured.
#[cfg(feature = "vera")]
fn vera_genesis(config: &Config) -> Result<vera::vera_rs::GenesisSource> {
    let configured = config.acp.vera_genesis_id.trim();
    if configured.is_empty() {
        return Ok(vera::vera_rs::GenesisSource::Unnamed);
    }
    let bytes = hex::decode(configured.strip_prefix("0x").unwrap_or(configured))
        .map_err(|e| Error::InvalidConfig(format!("vera_genesis_id: {e}")))?;
    let id = <[u8; 32]>::try_from(bytes.as_slice()).map_err(|_| {
        Error::InvalidConfig(format!("vera_genesis_id: {} bytes, not 32", bytes.len()))
    })?;
    Ok(vera::vera_rs::GenesisSource::Configured(id))
}

/// The worker that journals this node's vera.rs submissions under
/// `<rootdir>/vera-worker`, with its key in the node's keyring.
#[cfg(feature = "vera")]
pub(super) async fn open_vera_worker(
    config: &Config,
    edge: &edge::Edge,
    deployment: u64,
) -> Result<vera::vera_rs::NativeWorker> {
    let worker_config = config.clone();
    edge.spawn_blocking(move || {
        let keyring = crate::commands::open_keyring(&worker_config)?;
        vera::vera_rs::NativeWorker::open_with_keyring(
            &worker_config.rootdir.join("vera-worker"),
            Arc::from(keyring),
            deployment,
        )
        .map_err(|e| Error::InvalidConfig(format!("Vera worker: {e}")))
    })
    .await
    .map_err(|e| Error::InvalidConfig(format!("Vera worker startup: {e}")))?
}

/// Document ACP over a vera.rs provider: verified decisions without an access
/// cache, remote policies mirrored locally, owed registrations gated.
#[cfg(feature = "vera")]
pub(super) fn vera_setup(
    provider: Arc<vera::VeraRsProvider>,
    tuning: &vera::AcpTuning,
    store: Arc<storage::DynStore>,
    zanzibar_store: Arc<dyn acp::ZanzibarStore>,
    edge: &edge::Edge,
) -> DocumentAcpSetup {
    let document_acp = Arc::new(
        vera::VeraDocumentACP::new(provider.clone()).on_network(edge, tuning.request_timeout),
    );
    let dac_policies = db::DacPolicies::remote(document_acp.clone(), zanzibar_store);
    let gate = gate_external_acp(document_acp, store);
    // What a switch of the deployment's active device voided is owed again
    // through the gate's outbox.
    let owed = Arc::downgrade(&gate);
    let owed: std::sync::Weak<dyn acp::OweAgain> = owed;
    vera::VeraProvider::owe_voided_to(provider.as_ref(), owed);
    // A switch that voided more than the provider's journal keeps is rebuilt
    // from what the gate recorded.
    let recovery = Arc::downgrade(&gate);
    let recovery: std::sync::Weak<dyn acp::RecoverySource> = recovery;
    vera::VeraProvider::set_recovery_source(provider.as_ref(), recovery);
    DocumentAcpSetup {
        document_acp: gate.clone(),
        owed_gate: Some(gate),
        dac_policies: Arc::new(dac_policies),
        #[cfg(feature = "embedded-vera")]
        embedded_vera: None,
    }
}

#[cfg(all(test, feature = "vera"))]
mod tests {
    use super::*;

    #[test]
    fn the_configured_trust_period_reaches_the_provider_tuning() {
        let mut config = Config::default();
        config.acp.vera_trust_period = 45;
        assert_eq!(
            vera_tuning(&config).trust_period,
            std::time::Duration::from_secs(45)
        );
    }

    fn genesis(configured: &str) -> Result<vera::vera_rs::GenesisSource> {
        let mut config = Config::default();
        config.acp.vera_genesis_id = configured.into();
        vera_genesis(&config)
    }

    #[test]
    fn a_remote_node_without_a_genesis_identifier_refuses_terms_above_zero() {
        assert_eq!(genesis("").unwrap(), vera::vera_rs::GenesisSource::Unnamed);
        assert_eq!(
            genesis(&format!("0x{}", "ab".repeat(32))).unwrap(),
            vera::vera_rs::GenesisSource::Configured([0xab; 32])
        );
        assert_eq!(
            genesis(&"01".repeat(32)).unwrap(),
            vera::vera_rs::GenesisSource::Configured([1; 32])
        );
        for invalid in ["not-hex", "abcd"] {
            assert!(matches!(
                genesis(invalid),
                Err(Error::InvalidConfig(message)) if message.contains("vera_genesis_id")
            ));
        }
    }

    #[test]
    #[mantra_macros::req_test("defra.cli.start.vera_identity")]
    fn vera_requires_a_secp256k1_identity() {
        let mut config = Config::default();
        config.acp.document_type = AcpDocumentType::Vera;

        let secp256k1 =
            identity::RawIdentity::from_private_key(crypto::generate_secp256k1().unwrap()).unwrap();
        require_vera_identity_key(&config, Some(&secp256k1)).unwrap();

        let ml_dsa = identity::RawIdentity::from_identity_key_type(
            identity::IdentityKeyType::MlDsa65,
            &[7; 32],
        )
        .unwrap();
        let error = require_vera_identity_key(&config, Some(&ml_dsa)).unwrap_err();
        assert_eq!(
            error.to_string(),
            "invalid config: document ACP type vera requires a secp256k1 node identity, got mldsa65"
        );
    }

    #[cfg(feature = "embedded-vera")]
    #[test]
    fn embedded_vera_requires_a_secp256k1_identity() {
        let mut config = Config::default();
        config.acp.document_type = AcpDocumentType::VeraEmbedded;
        let ml_dsa = identity::RawIdentity::from_identity_key_type(
            identity::IdentityKeyType::MlDsa65,
            &[8; 32],
        )
        .unwrap();
        let error = require_vera_identity_key(&config, Some(&ml_dsa)).unwrap_err();
        assert_eq!(
            error.to_string(),
            "invalid config: document ACP type vera-embedded requires a secp256k1 node identity, got mldsa65"
        );
    }
}

#[cfg(test)]
mod nac_tests {
    use super::*;
    use acp::nac::{NacStatus, NodePermission};
    use identity::Identity as _;

    const OWNER: &str = "did:key:z6MkhaXgBZDvotDkL5257faiztiGiC2QtKLGpbnnEGta2doK";

    struct Fixture {
        pool: workers::Pool,
        store: Arc<storage::RegolithStore>,
    }

    impl Fixture {
        fn new() -> Self {
            let pool = workers::Pool::start(storage::with_worker_io(workers::Config::unplaced(1)))
                .unwrap();
            let options = storage::RegolithStoreOptions::memory().placed_on(&pool);
            let store = Arc::new(
                storage::RegolithStore::open_with_options("regolith-memory", options).unwrap(),
            );
            Self { pool, store }
        }

        /// One `defradb start` on this store, with or without the flag.
        async fn start(&self, node_enable: bool, owner: Option<&Did>) -> NacSetup {
            let mut config = Config::default();
            config.acp.node_enable = node_enable;
            Node::setup_nac_manager(
                &config,
                None,
                owner,
                Arc::clone(&self.store),
                Some(&self.pool),
            )
            .await
            .unwrap()
        }

        /// One `defradb start --node-acp-owner <owner_flag>` on this store,
        /// started with `--identity` `user` when given.
        async fn start_owned(&self, owner_flag: &Did, user: Option<&Did>) -> NacSetup {
            let mut config = Config::default();
            config.acp.node_owner = Some(owner_flag.to_string());
            Node::setup_nac_manager(
                &config,
                None,
                user,
                Arc::clone(&self.store),
                Some(&self.pool),
            )
            .await
            .unwrap()
        }
    }

    fn stranger() -> Did {
        identity::RawIdentity::from_private_key(crypto::generate_ed25519().unwrap())
            .unwrap()
            .did()
            .unwrap()
    }

    #[test]
    #[mantra_macros::req_test("defra.identity.yubikey.owner")]
    fn a_card_initializes_nac_without_an_inline_identity() {
        let fixture = Fixture::new();
        let owner = Did::new(OWNER).unwrap();
        let mut config = Config::default();
        config.acp.node_enable = true;
        workers::block_on(async {
            let setup = Node::setup_nac_manager(
                &config,
                Some(&owner),
                None,
                Arc::clone(&fixture.store),
                Some(&fixture.pool),
            )
            .await
            .unwrap();
            assert_eq!(setup.manager.owner().await.as_ref(), Some(&owner));
            assert!(!setup.manager.is_owner(&stranger()).await);
        })
        .unwrap();
        fixture.pool.shutdown_blocking().unwrap();
    }

    #[test]
    fn stored_nac_is_enforced_after_a_restart_without_the_flag() {
        let fixture = Fixture::new();
        let owner = Did::new(OWNER).unwrap();
        workers::block_on(async {
            let first = fixture.start(true, Some(&owner)).await;
            assert_eq!(first.manager.status().await, NacStatus::Enabled);
            drop(first);

            let restarted = fixture.start(false, None).await;
            assert_eq!(restarted.manager.status().await, NacStatus::Enabled);
            assert!(restarted.configured, "the NAC routes went unserved");
            assert!(
                restarted.enforced().is_some(),
                "the stored NAC went unchecked"
            );
            assert!(
                !restarted
                    .manager
                    .check_permission(&stranger(), NodePermission::CollectionGet)
                    .await
                    .unwrap(),
                "a stranger passed the stored NAC"
            );
        })
        .unwrap();
        fixture.pool.shutdown_blocking().unwrap();
    }

    #[test]
    #[mantra_macros::req_test("defra.node_options.nac_owner.first_setup")]
    fn the_owner_flag_owns_nac_from_its_first_setup_on() {
        let fixture = Fixture::new();
        let owner = Did::new(OWNER).unwrap();
        let (user, later) = (stranger(), stranger());
        workers::block_on(async {
            let first = fixture.start_owned(&owner, Some(&user)).await;
            assert_eq!(first.manager.status().await, NacStatus::Enabled);
            assert!(first.configured, "the owner flag left NAC off");
            assert_eq!(
                first.manager.owner().await,
                Some(owner.clone()),
                "the owner flag gave way to --identity"
            );
            drop(first);

            let restarted = fixture.start_owned(&later, None).await;
            assert_eq!(
                restarted.manager.owner().await,
                Some(owner),
                "a restart naming another owner replaced the first"
            );
            assert!(!restarted.manager.is_owner(&later).await);
        })
        .unwrap();
        fixture.pool.shutdown_blocking().unwrap();
    }

    #[test]
    fn a_store_never_configured_serves_no_nac_routes() {
        let fixture = Fixture::new();
        workers::block_on(async {
            let setup = fixture.start(false, None).await;
            assert_eq!(setup.manager.status().await, NacStatus::NotConfigured);
            assert!(!setup.configured);
            assert!(
                setup.enforced().is_none(),
                "a never-configured NAC is checked on every write and query"
            );
            assert!(setup
                .manager
                .check_permission(&stranger(), NodePermission::CollectionGet)
                .await
                .unwrap());
        })
        .unwrap();
        fixture.pool.shutdown_blocking().unwrap();
    }

    #[test]
    fn a_disabled_nac_keeps_its_routes_after_a_restart_without_the_flag() {
        let fixture = Fixture::new();
        let owner = Did::new(OWNER).unwrap();
        workers::block_on(async {
            let first = fixture.start(true, Some(&owner)).await;
            first
                .manager
                .disable_as(&db::NacCaller {
                    identity: Some(owner.clone()),
                    node: None,
                    ..Default::default()
                })
                .await
                .unwrap();
            drop(first);

            let restarted = fixture.start(false, None).await;
            assert_eq!(
                restarted.manager.status().await,
                NacStatus::DisabledTemporarily
            );
            assert!(restarted.configured, "re-enable went unserved");
            assert!(
                restarted.enforced().is_some(),
                "the disabled NAC went unchecked"
            );
        })
        .unwrap();
        fixture.pool.shutdown_blocking().unwrap();
    }
}
