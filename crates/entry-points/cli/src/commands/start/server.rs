//! Store and server initialization

use std::sync::Arc;
use std::time::Duration;

use tracing::info;

use super::embedding_api_key;
use super::node::{Node, ServerSetup};
use super::server_http::HttpServerArgs;
use crate::config::{AcpDocumentType, Config, DatastoreConfig};
use crate::error::{Error, Result};
use identity::Identity;

impl Node {
    /// Initialize store, database, P2P, and HTTP server.
    ///
    /// This function creates the database, loads collections, sets up the query
    /// runner with proper transaction support, and returns the HTTP server.
    ///
    /// Returns a [`ServerSetup`] holding the servers and background tasks
    /// tracked for graceful shutdown.
    #[allow(clippy::too_many_arguments)]
    pub(super) async fn init_store_and_server(
        store: Arc<storage::DynStore>,
        config: &Config,
        peer_seed: Option<defra_pinc::PeerSeeds>,
        user_identity: Option<std::sync::Arc<identity::RawIdentity>>,
        acp_store: Arc<dyn acp::AcpStore>,
        zanzibar_store: Arc<dyn acp::ZanzibarStore>,
        node_identity: Option<Arc<identity::RawIdentity>>,
        hardware_owner: Option<&identity::Did>,
        se_key: Option<[u8; 32]>,
        store_backups: Arc<storage::StoreBackups>,
        pool: &workers::Pool,
        edge: &edge::Edge,
    ) -> Result<ServerSetup> {
        let user_did = match &user_identity {
            Some(identity) => Some(identity.did().map_err(|e| {
                Error::InvalidIdentity(format!(
                    "failed to derive DID from --identity flag: {}. \
                     Verify your key is valid and matches --identity-key-type. \
                     Remove --identity flag to run without authentication.",
                    e
                ))
            })?),
            None => None,
        };

        let identity_key_bytes = user_identity.as_ref().map(|id| id.private_key_bytes());
        let node_did = node_identity
            .as_ref()
            .map(|identity| identity.did())
            .transpose()?;

        if let (Some(did), Some(identity)) = (&node_did, &node_identity) {
            defra_core::signing::store_identity(
                did.as_ref(),
                defra_core::signing::SigningConfig {
                    key_type: match identity.identity_key_type() {
                        identity::IdentityKeyType::Ed25519 => {
                            defra_core::signing::SigningKeyType::Ed25519
                        }
                        identity::IdentityKeyType::Secp256k1 => {
                            defra_core::signing::SigningKeyType::Secp256k1
                        }
                        identity::IdentityKeyType::Secp256r1 => {
                            defra_core::signing::SigningKeyType::Secp256r1
                        }
                        identity::IdentityKeyType::MlDsa65 => {
                            defra_core::signing::SigningKeyType::MlDsa65
                        }
                        other => {
                            return Err(Error::InvalidIdentity(format!(
                                "unsupported identity key type for node signing: {}",
                                other
                            )))
                        }
                    },
                    private_key_bytes:
                        defra_core::signing::SigningConfig::private_key_bytes_from_vec(
                            identity.private_key_bytes(),
                        ),
                    public_key_bytes: identity.public_key_bytes(),
                    public_key_hex: hex::encode(identity.public_key_bytes()),
                    remote_signer: None,
                    signing_authorization: None,
                },
            )
            .map_err(|e| Error::InvalidIdentity(e.to_string()))?;
            info!("Stored node identity signing config for DID {}", did);
        }

        let mut db_options = compaction_options(db::DbOptions::new(), &config.datastore)
            .with_max_txn_retries(config.datastore.max_txn_retries)
            .with_vector_memory_budget(config.datastore.vector_memory_budget)
            .with_max_merge_depth(config.datastore.max_merge_depth)
            .with_pool(pool.clone())
            .with_development(config.development)
            .with_store_backups(store_backups);
        if let Some(identity) = node_identity.as_ref() {
            db_options = db_options.with_node_identity_arc(identity.clone());
            info!("Database configured with node identity");
        } else if let Some(did) = defra_core::signing::find_remote_signer_did() {
            // A backup this node exports is sealed by the remote signer, not
            // left unsealed as a node without an identity's is
            // (`defra.backup.car.seal`).
            db_options = db_options.with_node_identity_did(did.clone());
            info!("Database configured with remote signer identity {did}");
        }
        db_options = db_options
            .with_embedding_url(config.embedding.url.clone())
            .with_embedding_model(config.embedding.model.clone())
            .with_embedding_api_key(embedding_api_key(config));

        let mut database = db::DB::open_from_arc_with_options(store.clone(), db_options)
            .await
            .map_err(|e| Error::Storage(storage::Error::Other(e.to_string())))?;

        let event_bus: Arc<dyn events::Bus> = Arc::new(events::ChannelBus::new());
        database.set_event_bus(event_bus.clone());
        info!("Event bus configured for subscriptions");
        database.set_network(edge.clone());

        let database = Arc::new(database);

        let collection_count = database
            .list_collections()
            .map_err(|e| Error::Storage(storage::Error::Other(e.to_string())))?
            .len();
        info!("Loaded {} collection schema(s)", collection_count);

        let downsample_task = Some(database.clone().start_downsample_task());
        info!("Downsample worker enabled");

        let vector_rebuild_task = Some(database.clone().start_vector_rebuild_task());
        info!("Vector index rebuild worker enabled");

        let compaction_task = database.clone().start_compaction_task();
        if compaction_task.is_some() {
            info!("Idle store compaction enabled");
        }

        let tree_reclaim_task = Some(database.start_tree_reclaim());
        database.start_resumed_index_backfills();
        database.start_owed_view_builds();

        let acp_setup = Self::setup_document_acp(
            config,
            identity_key_bytes.as_deref(),
            acp_store,
            store.clone(),
            zanzibar_store.clone(),
            event_bus.clone(),
            edge,
        )
        .await?;

        if config.acp.document_type != AcpDocumentType::None {
            database.set_dac_policies(acp_setup.dac_policies.clone());
            database.set_document_acp(acp_setup.document_acp.clone());
        }

        let mut p2p_setup = Self::setup_p2p(
            store.clone(),
            database.clone(),
            event_bus.clone(),
            config,
            peer_seed,
            node_identity,
            se_key,
            acp_setup.document_acp.clone(),
            edge,
        )
        .await?;

        let nac = Self::setup_nac_manager(
            config,
            hardware_owner,
            user_did.as_ref(),
            database.store().clone(),
            database.pool(),
        )
        .await?;

        // Wire the NAC manager into the DB so DB-layer `check_node_access` calls
        // go live (first-call-wins via the DB's OnceCell). A node NAC was never
        // configured on gets none: it serves no NAC routes, so every check
        // would allow for the whole run.
        if let Some(manager) = nac.enforced() {
            database.set_nac_manager(manager);
        }

        // Populate the manage-channel serve deps now that the controller exists;
        // until this fires the event loop drops inbound manage requests rather
        // than serving them. The controller's core checks each op's node access.
        if let (Some(hooks), Some(controller), Some(correlator), Some(query_correlator)) = (
            p2p_setup.manage_hooks.as_ref(),
            p2p_setup.manage_controller.as_ref(),
            p2p_setup.manage_correlator.as_ref(),
            p2p_setup.manage_query_correlator.as_ref(),
        ) {
            let _ = hooks.set(defra_p2p_adapter::manage::hooks::ManageHooks {
                ops: controller.clone(),
                correlator: correlator.clone(),
                query_correlator: query_correlator.clone(),
            });
        }
        // Only now, with NAC wired, does the node dial its bootstrap peers.
        if let Some(connect) = p2p_setup.connect_bootstrap.take() {
            connect();
        }

        // Build + wire the KMS (mirrors crates/entry-points/defra-node/src/assemble.rs). The P2P
        // transport was created earlier; the NacDacPolicy needs document_acp +
        // NAC which exist here (PR #4778 ordering).
        {
            // Blockstore-backed KeyStore (mirrors Go's internal/kms/enc_store.go):
            // the KMS serves DEKs for ANY encrypted write by reading/writing the
            // node's durable encstore→blockstore, not a RAM-only map. The DB owns
            // the blockstore Arc (set_kms_blockstore) so the adapter can hold a
            // Weak and avoid the lock-pinning cycle (#976) while sharing the cache.
            let kms_blockstore = database.set_kms_blockstore(Arc::new(
                blockstore::DefraBlockstore::new(store.clone(), true)
                    .with_max_txn_retries(database.options().max_txn_retries())
                    .placed_on(database.pool()),
            ));
            let enc_block_store: Arc<dyn kms::EncBlockStore> =
                Arc::new(db::DbEncBlockStore::new(database.clone(), kms_blockstore));
            let kms_store: Arc<dyn kms::KeyStore> =
                Arc::new(kms::BlockstoreKeyStore::new(enc_block_store));
            let doc_lookup: Arc<dyn kms::DocCollectionLookup> =
                Arc::new(db::DbDocCollectionLookup::new(database.clone()));
            let policy = Arc::new(kms::NacDacPolicy::new(
                acp_setup.document_acp.clone(),
                doc_lookup,
            ));
            if let Some(manager) = nac.enforced() {
                policy.set_node_acp(Arc::new(db::DbNodeAcpRead::new(manager)));
            }

            // Node identity used for cross-peer DEK requests. Anonymous nodes
            // use a stable placeholder DID.
            let node_did = database.node_did().unwrap_or_else(|| {
                identity::Did::new("did:key:z6MkhaXgBZDvotDkL5257faiztiGiC2QtKLGpbnnEGta2doK")
                    .expect("static anonymous DID parses")
            });

            let transports: Vec<Arc<dyn kms::KeyTransport>> = match p2p_setup.kms_transport.clone()
            {
                Some(t) => vec![t],
                None => vec![],
            };
            let kms_service: Arc<dyn kms::KmsService> = Arc::new(kms::DefraKms::with_inputs(
                kms_store,
                transports,
                policy as Arc<dyn kms::AccessPolicy>,
                Arc::new(db::DbBlockDocIDResolver::new(database.clone())),
                node_did,
                kms::KmsInputs::on(edge),
            ));
            kms_service.set_local_peer_id(p2p_setup.local_peer_id.clone());

            // Serve handler with a Weak to break the transport↔kms Arc cycle.
            if let Some(kt) = p2p_setup.kms_transport.as_ref() {
                struct KmsServeHandler {
                    kms: std::sync::Weak<dyn kms::KmsService>,
                }
                #[async_trait::async_trait]
                impl kms::IncomingHandler for KmsServeHandler {
                    async fn handle(
                        &self,
                        from: kms::PeerIdentity,
                        req: kms::FetchEncryptionKeyRequest,
                    ) -> kms::Result<kms::FetchEncryptionKeyReply> {
                        match self.kms.upgrade() {
                            Some(k) => k.serve_request(from, req).await,
                            None => Err(kms::Error::Internal("kms dropped".into())),
                        }
                    }
                }
                kt.install_handler(Arc::new(KmsServeHandler {
                    kms: Arc::downgrade(&kms_service),
                }));
            }
            if let Some(wire_kms) = p2p_setup.wire_kms.take() {
                wire_kms(kms_service.clone());
            }
            database.set_kms(kms_service.clone());
        }

        let query_setup = Self::setup_query_runner(
            database.clone(),
            config,
            acp_setup.document_acp.clone(),
            p2p_setup.mutator.clone(),
            p2p_setup.txn_broadcaster.clone(),
            p2p_setup.se_transport.take(),
        )
        .await?;

        let txn_cleanup_task = if config.api.transaction_idle_timeout > 0 {
            if config.api.transaction_cleanup_interval == 0 {
                return Err(Error::InvalidConfig(
                    "api.transaction_cleanup_interval must be > 0 when transaction_idle_timeout is enabled"
                        .to_string(),
                ));
            }

            let max_idle_age = Duration::from_secs(config.api.transaction_idle_timeout);
            let sweep_interval = Duration::from_secs(config.api.transaction_cleanup_interval);
            info!(
                max_idle_age_secs = config.api.transaction_idle_timeout,
                sweep_interval_secs = config.api.transaction_cleanup_interval,
                "Transaction idle cleanup worker enabled"
            );
            Some(
                query_setup
                    .registry
                    .start_stale_transaction_cleanup(max_idle_age, sweep_interval),
            )
        } else {
            info!("Transaction idle cleanup worker disabled");
            None
        };

        // Every server the node runs translates to one client API.
        let client = Self::core_client(config, &query_setup, &acp_setup);
        // The HTTP server runs in a scope of its own, so shutdown drains its
        // requests in flight apart from the rest of the network.
        let http_scope = edge.scope();
        let http_server = Self::build_http_server(HttpServerArgs {
            database: database.clone(),
            config,
            event_bus,
            query_setup: &query_setup,
            client: client.clone(),
            p2p_adapter: p2p_setup.http_adapter.clone(),
            manage_requester: p2p_setup.manage_requester.clone(),
            // The NAC routes, only on a node NAC was configured on.
            nac_adapter: nac.configured.then_some(nac.adapter),
            user_did: user_did.as_ref(),
            node_identity_did: node_did.as_ref().map(ToString::to_string),
            edge: http_scope.edge().clone(),
        })?;
        #[cfg(feature = "postgres")]
        let (pg_scope, pg_server) = {
            let pg_scope = edge.scope();
            let pg_server =
                Self::build_pg_server(client, config, &query_setup, pg_scope.edge()).await?;
            (pg_scope, pg_server)
        };

        let signing_did = super::server_http::signing_did(user_did.as_ref(), node_did.as_ref());
        if let Some(did) = signing_did.filter(|did| {
            !config.datastore.no_signing && defra_core::signing::get_identity(did).is_some()
        }) {
            database.set_background_signer(did);
        }
        // Started last: what it writes needs the KMS, the signer and P2P.
        let deferred_index_task = Some(database.clone().start_owed_work());
        #[cfg(feature = "vera")]
        let refused_create_cleanup = acp_setup
            .owed_gate
            .clone()
            .map(|gate| database.start_refused_create_cleanup(gate));
        let owed_drainer = acp_setup.owed_gate.map(|gate| {
            workers::spawn_background(Some(pool), "acp::redrive_owed", move || async move {
                acp::drain_owed_changes(gate).await;
            })
        });

        let compiled_query_sharing =
            match (&p2p_setup.application_topics, &query_setup.compiled_queries) {
                (Some(topics), Some(queries)) => queries.share().map(|ends| {
                    defra_p2p_adapter::spawn_compiled_query_sharing(topics.clone(), ends, edge)
                }),
                _ => None,
            };

        Ok(ServerSetup {
            database,
            p2p_tasks: p2p_setup.p2p_tasks,
            compiled_queries: query_setup.compiled_queries,
            compiled_query_sharing,
            downsample_task,
            vector_rebuild_task,
            compaction_task,
            deferred_index_task,
            tree_reclaim_task,
            #[cfg(feature = "vera")]
            refused_create_cleanup,
            txn_cleanup_task,
            owed_drainer,
            http_server,
            http_scope,
            #[cfg(feature = "postgres")]
            pg_server,
            #[cfg(feature = "postgres")]
            pg_scope,
            #[cfg(feature = "embedded-vera")]
            embedded_vera: acp_setup.embedded_vera,
        })
    }
}

/// `options` with the node's compaction periods: how long without a write
/// before the store is compacted, and the soft deadline a clean close checks
/// before each compaction slice.
/// 0 turns the period off.
pub(crate) fn compaction_options(
    options: db::DbOptions,
    datastore: &DatastoreConfig,
) -> db::DbOptions {
    options
        .with_compact_idle_after(Duration::from_secs(datastore.compact_idle_secs))
        .with_compact_on_close_budget(Duration::from_secs(datastore.compact_on_close_secs))
}

#[cfg(test)]
mod compaction_tests {
    use super::*;

    #[test]
    fn the_datastore_periods_become_the_databases_compaction_periods_and_zero_is_off() {
        let mut datastore = DatastoreConfig {
            compact_idle_secs: 300,
            compact_on_close_secs: 20,
            ..DatastoreConfig::default()
        };
        let options = compaction_options(db::DbOptions::new(), &datastore);
        assert_eq!(options.compact_idle_after(), Some(Duration::from_secs(300)));
        assert_eq!(
            options.compact_on_close_budget(),
            Some(Duration::from_secs(20))
        );
        datastore.compact_idle_secs = 0;
        datastore.compact_on_close_secs = 0;
        let options = compaction_options(db::DbOptions::new(), &datastore);
        assert_eq!(options.compact_idle_after(), None);
        assert_eq!(options.compact_on_close_budget(), None);
    }
}
