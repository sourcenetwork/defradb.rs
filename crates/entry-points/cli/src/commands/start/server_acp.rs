//! ACP and NAC initialization helpers for Node startup.

use std::sync::Arc;

use tracing::info;

use super::node::Node;
use crate::config::Config;
use crate::error::{Error, Result};
use identity::Did;

pub(super) struct DocumentAcpSetup {
    pub(super) document_acp: Arc<dyn acp::DocumentACP>,
    /// The node's DAC policies, installed on the database.
    pub(super) dac_policies: Arc<db::DacPolicies>,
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
    pub(super) fn setup_document_acp(
        zanzibar_store: Arc<dyn acp::ZanzibarStore>,
    ) -> DocumentAcpSetup {
        info!("Document ACP configured (local)");
        let document_acp = Arc::new(acp::ZanzibarDocumentACP::new(zanzibar_store.clone()));
        DocumentAcpSetup {
            document_acp,
            dac_policies: Arc::new(db::DacPolicies::local(zanzibar_store)),
        }
    }

    /// The node's NAC manager, always built and loaded from the store, as Go
    /// loads it whatever the flags (`db_nac.go`): a node a previous run
    /// enabled NAC on stays enforced when restarted without
    /// `--node-acp-enable`. The flags only enable a store not yet configured,
    /// owned by `--node-acp-owner` or else the `--identity` starting the node.
    pub(super) async fn setup_nac_manager<S>(
        config: &Config,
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
        let owner = config.acp.node_owner_did()?.or_else(|| user_did.cloned());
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
            Node::setup_nac_manager(&config, owner, Arc::clone(&self.store), Some(&self.pool))
                .await
                .unwrap()
        }

        /// One `defradb start --node-acp-owner <owner_flag>` on this store,
        /// started with `--identity` `user` when given.
        async fn start_owned(&self, owner_flag: &Did, user: Option<&Did>) -> NacSetup {
            let mut config = Config::default();
            config.acp.node_owner = Some(owner_flag.to_string());
            Node::setup_nac_manager(&config, user, Arc::clone(&self.store), Some(&self.pool))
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
