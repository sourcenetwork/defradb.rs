//! The one node assembly, which [`crate::NodeBuilder::build`] ends in.

use std::sync::atomic::AtomicBool;
use std::sync::Arc;

use regolith::sync::{Notify, OnceCell};

#[cfg(not(target_arch = "wasm32"))]
use crate::background_tasks::BackgroundTasks;
use crate::config::{NodeConfig, TransportConfig};
use crate::network::NodeEdge;
use crate::{acp_ops, db_impls, node_acp, node_identity, timeout_secs};
use crate::{Error, Node, Result};

#[cfg(feature = "p2p")]
use crate::access_hooks::AccessHooks;
#[cfg(feature = "otel")]
use crate::TelemetryHandle;
#[cfg(not(target_arch = "wasm32"))]
use crate::TransactionCleanupConfig;

#[cfg(all(test, feature = "p2p"))]
pub(crate) type TestKmsTransportWrapper =
    Arc<dyn Fn(Arc<dyn kms::KeyTransport>) -> Arc<dyn kms::KeyTransport> + Send + Sync>;

/// What a build takes besides its [`NodeConfig`]: the settings that are not
/// plain values, and the ones only [`crate::NodeBuilder`] sets.
#[derive(Default)]
pub(crate) struct Extras {
    pub embedding_url: Option<String>,
    pub embedding_model: Option<String>,
    pub embedding_api_key: Option<String>,
    pub txn_ownership: db::TxnOwnership,
    pub document_projector: Option<Arc<dyn db::DocumentMutationProjector>>,
    pub replica_registration: Option<db::merge::ReplicaRegistration>,
    /// The `@chunk` cutters the node cuts with, the text one included.
    pub cutters: chunk_split::split::Cutters,
    #[cfg(all(test, feature = "p2p"))]
    pub kms_transport_wrapper: Option<TestKmsTransportWrapper>,
    /// How to start compiled queries; `None` runs without them.
    #[cfg(not(target_arch = "wasm32"))]
    pub compiled_queries: Option<db::compiled_queries::CompiledQueryOptions>,
    #[cfg(not(target_arch = "wasm32"))]
    pub purge_handler: Option<Arc<dyn crate::PurgeHandler>>,
    #[cfg(not(target_arch = "wasm32"))]
    pub development: bool,
    #[cfg(not(target_arch = "wasm32"))]
    pub wipe_target: storage::WipeTarget,
    #[cfg(not(target_arch = "wasm32"))]
    pub transaction_cleanup: Option<TransactionCleanupConfig>,
    #[cfg(feature = "http")]
    pub serves_http: bool,
    /// Whether peers may manage collections: what the HTTP server is set to.
    #[cfg(feature = "p2p")]
    pub collection_management: bool,
    #[cfg(feature = "p2p")]
    pub access_hooks: Option<AccessHooks>,
    #[cfg(feature = "p2p")]
    pub stream_protocols: Vec<defra_pinc::StreamRegistration>,
    #[cfg(feature = "p2p")]
    pub local_links: Option<defra_pinc::LinkConfig>,
    /// The HTTP server's request timeout, on a node that has one.
    #[cfg(feature = "p2p")]
    pub http_timeout: Option<std::time::Duration>,
    /// What bounds a backup a peer uploads: the HTTP server's limits on a node
    /// that has one.
    #[cfg(feature = "p2p")]
    pub backup_limits: db::client::serve::BackupLimits,
    #[cfg(feature = "otel")]
    pub telemetry: Option<TelemetryHandle>,
}

/// The worker pool a node's data path runs on: `config` (the pool's
/// defaults when unset), with the network runtime's timer running its
/// stuck-poll monitor when the node has one.
fn start_node_pool(
    config: Option<workers::Config>,
    edge: Option<&edge::Edge>,
) -> Result<workers::Pool> {
    storage::start_pool(
        config.unwrap_or_default(),
        edge.map(edge::Edge::pool_monitor),
    )
    .map_err(Error::WorkerPoolStart)
}

/// Access hooks need a P2P transport.
#[cfg(feature = "p2p")]
pub(crate) fn check_access_hooks(config: &NodeConfig, hooks: Option<&AccessHooks>) -> Result<()> {
    if hooks.is_some() && matches!(config.transport, TransportConfig::None) {
        return Err(Error::AccessHooksNeedP2P);
    }
    Ok(())
}

pub(crate) async fn assemble<O>(
    open_store: O,
    config: NodeConfig,
    workers: Option<workers::Config>,
    extras: Extras,
) -> Result<Node>
where
    O: AssembleCallback,
{
    // Everything the config can refuse is checked before anything opens, so a
    // refusal has nothing to close.
    let signing = config.effective_signing()?;
    // An identity the node generated only because Vera mode signs is a
    // signature, not a principal: requests that name nobody still act as
    // no one.
    let signs_only =
        config.signing == crate::NodeSigning::Disabled && signing != crate::NodeSigning::Disabled;
    let NodeConfig {
        peer_keyring,
        start_peer_key,
        persistence,
        transport,
        edge: given_edge,
        signing: _,
        identity_only,
        requests_as_callers,
        document_acp: document_acp_config,
        query_limits,
        max_txn_retries,
        deferred_index_sweep,
        vector_index_sweep,
        chunk_size,
        vector_memory_budget,
        node_acp_enabled,
        node_acp_owner,
        development,
        query_timeout,
        relationship_lookup_timeout,
        introspection_cache,
        compiled_queries: _,
        compiled_query_cache_bytes: _,
        compiled_query_sharing: _,
        compiled_query_gate: _,
        replication_filter,
        index_build_gate,
        action_start_gate,
        backup_export_gate,
        backfill_batch_docs,
        commit_gate,
        backup_dir,
    } = config;
    let introspection_cache = introspection_cache.unwrap_or(true);
    #[cfg(not(feature = "p2p"))]
    let _ = (&peer_keyring, &start_peer_key, &transport);

    let event_bus: Arc<dyn events::Bus> = Arc::new(events::ChannelBus::default());
    let node_identity::NodeIdentity {
        raw: raw_identity,
        did: node_identity_did,
        hold: signing_key_hold,
    } = node_identity::create_node_identity(&signing)?;
    let node_p2p_identity = raw_identity.map(Arc::new);
    if identity_only && node_identity_did.is_none() {
        return Err(Error::IdentityOnlyNeedsIdentity);
    }
    let node_did = node_identity_did
        .as_ref()
        .map(|did| identity::Did::new(did.clone()))
        .transpose()
        .map_err(Error::InvalidNodeIdentityDid)?;
    // The identity a request without its own acts as: the node's, when it
    // signs with it. An identity-only node's requests act as their caller,
    // and so do those of a node told to run requests as their callers.
    let node_query_identity = node_did
        .clone()
        .filter(|_| !identity_only && !signs_only && !requests_as_callers);

    let nac_owner = nac_owner(
        node_acp_enabled,
        node_acp_owner.as_deref(),
        &node_identity_did,
        node_p2p_identity.is_some(),
    )?;
    #[cfg(feature = "p2p")]
    match &transport {
        TransportConfig::Pinc(pinc) => {
            drop(pinc.sync.retry_schedule()?);
            pinc.rpc_limits
                .validate()
                .map_err(crate::Error::InvalidRpcLimits)?;
        }
        TransportConfig::None => {}
    }

    // The node's network runtime comes next, so a failure to start it
    // leaves no network work behind.
    #[cfg(feature = "http")]
    let serves_http = extras.serves_http;
    #[cfg(not(feature = "http"))]
    let serves_http = false;
    let runs_transport = !matches!(transport, TransportConfig::None);
    let network = NodeEdge::start(
        given_edge,
        node_identity_did.is_some()
            || serves_http
            || runs_transport
            || !matches!(document_acp_config, crate::DocumentAcpConfig::Local),
    )?;

    // The data path's worker pool comes before the store, which places its
    // compaction threads by the pool's plan; the network runtime's timer,
    // when the node has one, runs the pool's stuck-poll monitor.
    let pool = start_node_pool(workers, network.as_ref().map(NodeEdge::edge))?;
    let store = open_store(&pool)?;

    let cutters = extras.cutters.clone();
    let mut db_options = db::DbOptions::default()
        .with_pool(pool)
        .with_cutters(cutters.clone())
        .with_development(development);
    if let Some(url) = extras.embedding_url {
        db_options = db_options.with_embedding_url(url);
    }
    if let Some(model) = extras.embedding_model {
        db_options = db_options.with_embedding_model(model);
    }
    if let Some(api_key) = extras.embedding_api_key {
        db_options = db_options.with_embedding_api_key(api_key);
    }
    if let Some(retries) = max_txn_retries {
        db_options = db_options.with_max_txn_retries(retries);
    }
    if let Some(every) = deferred_index_sweep {
        db_options = db_options.with_deferred_index_sweep(every);
    }
    if let Some(every) = vector_index_sweep {
        db_options = db_options.with_vector_index_sweep(every);
    }
    if let Some(size) = chunk_size {
        db_options = db_options.with_chunk_size(size);
    }
    if let Some(bytes) = vector_memory_budget {
        db_options = db_options.with_vector_memory_budget(bytes);
    }
    if let Some(filter) = replication_filter {
        db_options = db_options.with_replication_filter(filter.0);
    }
    if let Some(gate) = index_build_gate {
        db_options = db_options.with_index_build_gate(gate.0);
    }
    if let Some(gate) = action_start_gate {
        db_options = db_options.with_action_start_gate(gate.0);
    }
    if let Some(gate) = backup_export_gate {
        db_options = db_options.with_backup_export_gate(gate.0);
    }
    if let Some(docs) = backfill_batch_docs {
        db_options = db_options.with_backfill_batch_docs(docs);
    }
    if let Some(gate) = commit_gate {
        db_options = db_options.with_commit_gate(gate.0);
    }
    if let Some(identity) = node_p2p_identity.as_ref() {
        db_options = db_options.with_node_identity_arc(identity.clone());
    } else if let Some(did) = node_identity_did.as_ref() {
        // A node whose identity is a registered remote signer holds no key
        // here, so its backups are sealed through that signer
        // (`defra.backup.car.seal`).
        db_options = db_options.with_node_identity_did(did.clone());
    }
    // The database's own merges, a backup restore's among them, walk as far
    // as the transport's.
    #[cfg(feature = "p2p")]
    if let TransportConfig::Pinc(pinc) = &transport {
        db_options = db_options.with_max_merge_depth(pinc.max_merge_depth);
    }
    #[cfg(not(target_arch = "wasm32"))]
    {
        let backups = match persistence {
            crate::Persistence::Persistent => storage::StoreBackups::on_disk(&store, backup_dir)?,
            crate::Persistence::Memory => storage::StoreBackups::in_memory(),
        };
        db_options = db_options.with_store_backups(Arc::new(backups));
    }
    #[cfg(target_arch = "wasm32")]
    let _ = backup_dir;
    let embedding_config = db_options.embedding_config();
    #[cfg(not(target_arch = "wasm32"))]
    let transaction_stats = storage::Store::transaction_stats_handle(store.as_ref());

    let mut database = db::DB::open_from_arc_with_options(store.clone(), db_options)
        .await
        .map_err(Error::DatabaseOpen)?;
    database.set_event_bus(event_bus.clone());
    if let Some(network) = network.as_ref() {
        database.set_network(network.edge().clone());
    }
    #[cfg(feature = "p2p")]
    if let Some(hooks) = &extras.access_hooks {
        hooks.install(&database);
    }
    if let Some(registration) = extras.replica_registration.clone() {
        database.set_replica_registration(registration);
    }
    let database = Arc::new(database);

    // Node access control: always present, off until enabled. At startup it is
    // enabled only when asked for, and then the configured owner, or else the
    // node identity, owns the policy (see nac_owner). DB-layer node operations
    // run by the node itself are always allowed (the node-DID bypass in
    // check_node_access).
    let nac_manager = close_on_error(
        &database,
        node_acp::create_nac_manager(
            store.clone(),
            nac_owner.as_ref(),
            database.options().max_txn_retries(),
            development,
        )
        .await,
    )
    .await?;
    database.set_nac_manager(nac_manager.clone());

    let acp_setup = close_on_error(
        &database,
        node_acp::create_document_acp(
            store.clone(),
            persistence,
            &document_acp_config,
            network.as_ref().map(NodeEdge::edge),
            Some(event_bus.clone()),
        )
        .await,
    )
    .await?;
    database.set_document_acp(acp_setup.document_acp.clone());
    let document_acp = database
        .document_acp()
        .expect("document ACP was just installed")
        .clone();
    // A store that owes changes in a layout this version cannot read is
    // refused before anything is served from it.
    close_on_error(
        &database,
        document_acp.check_owed_layout().await.map_err(Error::from),
    )
    .await?;
    #[cfg(feature = "vera")]
    acp_setup
        .document_acp
        .watch_owed_refusals(Arc::new(crate::owed_drainer::PublishRefusals(
            event_bus.clone(),
        )));
    if let Some(projector) = extras.document_projector {
        // The projector is the node's own trusted actor: an identity-only
        // node still gives it the node's DID.
        let actor = close_on_error(
            &database,
            node_did
                .clone()
                .ok_or(Error::DocumentProjectorNeedsIdentity),
        )
        .await?;
        close_on_error(
            &database,
            database
                .set_document_projector(projector, document_acp.clone(), actor)
                .map_err(Error::DatabaseOpen),
        )
        .await?;
        close_on_error(
            &database,
            database
                .reconcile_document_projector()
                .await
                .map_err(Error::DatabaseOpen),
        )
        .await?;
    }
    #[cfg(not(target_arch = "wasm32"))]
    let compiled_queries = match extras.compiled_queries {
        Some(options) => Some(
            close_on_error(
                &database,
                db::compiled_queries::CompiledQueries::start(&database, options)
                    .await
                    .map_err(Error::from),
            )
            .await?,
        ),
        None => None,
    };
    #[cfg(feature = "vera")]
    let remote_acp = acp_setup.vera_acp.is_some();
    #[cfg(not(feature = "vera"))]
    let remote_acp = false;
    #[cfg(feature = "p2p")]
    let strict_replicated_doc_access = remote_acp;

    // P2P setup (affects mutator choice)
    #[cfg(feature = "p2p")]
    let mut p2p_setup = {
        let setup = match (&transport, network.as_ref()) {
            (TransportConfig::Pinc(pinc), Some(network)) => crate::pinc_runtime::setup_pinc(
                store.clone(),
                database.clone(),
                event_bus.clone(),
                pinc,
                node_p2p_identity.clone(),
                document_acp.clone(),
                strict_replicated_doc_access,
                peer_keyring.as_ref(),
                start_peer_key.as_ref(),
                network.sibling(),
                extras.stream_protocols,
                extras.local_links,
                extras.http_timeout,
                persistence == crate::Persistence::Persistent,
            )
            .await
            .map(Some),
            // A transport always has a runtime here: it is network work.
            _ => Ok(None),
        };
        match setup {
            Ok(setup) => setup,
            Err(error) => {
                if let Err(close_error) = database.close().await {
                    tracing::warn!(%close_error, "failed to close database after P2P setup error");
                }
                return Err(error);
            }
        }
    };

    #[cfg(feature = "p2p")]
    if let Some(setup) = p2p_setup.as_mut() {
        // Populate the manage-channel serve deps now that the controller and
        // NAC manager exist; until this fires the event loop drops inbound
        // manage requests rather than serving them unauthenticated.
        let _ = setup
            .manage_hooks
            .set(defra_p2p_adapter::manage::hooks::ManageHooks {
                ops: setup.manage_controller.clone(),
                correlator: setup.manage_correlator.clone(),
                query_correlator: setup.manage_query_correlator.clone(),
            });
    }

    // Choose mutator: BroadcastMutator if P2P, AutoCommitMutator otherwise
    #[cfg(feature = "p2p")]
    let mutator: Arc<dyn query::DocMutator> = match p2p_setup.as_ref() {
        Some(setup) => setup.mutator.clone(),
        None => Arc::new(db::AutoCommitMutator::new(database.clone())),
    };
    #[cfg(not(feature = "p2p"))]
    let mutator: Arc<dyn query::DocMutator> =
        Arc::new(db::AutoCommitMutator::new(database.clone()));

    let fetcher = db::LensedAutoCommitFetcher::new(database.clone());
    let provider: Arc<dyn query::CollectionProvider> =
        db::DbCollectionProvider::new_arc(database.clone());

    #[cfg(feature = "p2p")]
    let peer_transactions = match &transport {
        TransportConfig::Pinc(pinc) => pinc.rpc_limits.transactions_per_peer,
        _ => db::DEFAULT_PEER_TRANSACTIONS,
    };
    #[cfg(not(feature = "p2p"))]
    let peer_transactions = db::DEFAULT_PEER_TRANSACTIONS;
    #[cfg(feature = "p2p")]
    let txn_broadcaster: Option<Arc<dyn db::event::emission::TxnBroadcaster>> = p2p_setup
        .as_ref()
        .map(|setup| setup.txn_broadcaster.clone());
    #[cfg(not(feature = "p2p"))]
    let txn_broadcaster: Option<Arc<dyn db::event::emission::TxnBroadcaster>> = None;

    let registry = Arc::new(
        txn_broadcaster
            .map(|broadcaster| {
                db::DbTransactionRegistry::with_broadcaster(database.clone(), broadcaster)
            })
            .unwrap_or_else(|| db::DbTransactionRegistry::new(database.clone()))
            .with_ownership(extras.txn_ownership)
            .with_peer_transactions(peer_transactions),
    );

    #[cfg(feature = "managed-p2p")]
    {
        // The KMS comes once document ACP and NAC exist: a blockstore-backed key
        // store, the NAC/DAC release policy and, when the node has P2P, its
        // pubsub transport. Without it encrypted blocks replicate but no peer can
        // fetch the DEK, so encrypted documents never become readable on replicas.
        let kms: Arc<dyn kms::KmsService> = {
            // The KMS serves DEKs for ANY encrypted write by reading and writing
            // the node's durable encstore->blockstore, not a RAM-only map. The DB
            // owns the blockstore Arc (set_kms_blockstore) so the adapter can hold
            // a Weak and avoid the lock-pinning cycle (#976).
            let kms_blockstore = database.set_kms_blockstore(Arc::new(
                blockstore::DefraBlockstore::new(store.clone(), true)
                    .with_max_txn_retries(database.options().max_txn_retries())
                    .placed_on(database.pool()),
            ));
            let enc_block_store: Arc<dyn kms::EncBlockStore> =
                Arc::new(db::DbEncBlockStore::new(database.clone(), kms_blockstore));
            let key_store: Arc<dyn kms::KeyStore> =
                Arc::new(kms::BlockstoreKeyStore::new(enc_block_store));
            let doc_lookup: Arc<dyn kms::DocCollectionLookup> =
                Arc::new(db::DbDocCollectionLookup::new(database.clone()));
            let policy = Arc::new(kms::NacDacPolicy::new(document_acp.clone(), doc_lookup));
            policy.set_node_acp(Arc::new(db::DbNodeAcpRead::new(nac_manager.clone())));

            // Node identity used for cross-peer DEK requests. Anonymous nodes use
            // a stable placeholder DID.
            let kms_node_did = database.node_did().unwrap_or_else(|| {
                identity::Did::new("did:key:z6MkhaXgBZDvotDkL5257faiztiGiC2QtKLGpbnnEGta2doK")
                    .expect("static anonymous DID parses")
            });

            #[cfg(feature = "p2p")]
            let transports: Vec<Arc<dyn kms::KeyTransport>> = match p2p_setup.as_ref() {
                Some(setup) => {
                    let transport = setup.kms_transport.clone();
                    #[cfg(all(test, feature = "p2p"))]
                    let transport = match &extras.kms_transport_wrapper {
                        Some(wrap) => wrap(transport),
                        None => transport,
                    };
                    vec![transport]
                }
                None => vec![],
            };
            #[cfg(not(feature = "p2p"))]
            let transports: Vec<Arc<dyn kms::KeyTransport>> = vec![];

            Arc::new(kms::DefraKms::with_inputs(
                key_store,
                transports,
                policy as Arc<dyn kms::AccessPolicy>,
                Arc::new(db::DbBlockDocIDResolver::new(database.clone())),
                kms_node_did,
                network
                    .as_ref()
                    .map(|network| kms::KmsInputs::on(network.edge()))
                    .unwrap_or_default(),
            ))
        };

        // Bind this node's transport peer id into the KMS so served ECIES
        // replies carry the correct AAD peer id, and wire the KMS into the
        // transport's serve handler and merge handler.
        #[cfg(feature = "p2p")]
        if let Some(setup) = p2p_setup.as_mut() {
            kms.set_local_peer_id(setup.local_peer_id.clone());
            database.set_peer_id(setup.local_peer_id.clone());

            // A Weak ref breaks the transport<->kms Arc cycle (transport holds
            // handler -> kms -> transports -> transport).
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
                        Some(kms) => kms.serve_request(from, req).await,
                        None => Err(kms::Error::Internal("kms dropped".into())),
                    }
                }
            }
            setup
                .kms_transport
                .install_handler(Arc::new(KmsServeHandler {
                    kms: Arc::downgrade(&kms),
                }));

            if let Some(wire_kms) = setup.wire_kms.take() {
                wire_kms(kms.clone());
            }
        }

        // Wire the KMS into the write path (DB-held, read by doc_mutator).
        database.set_kms(kms);
    }

    // Assemble query runner
    let pool = database.pool().cloned();
    let query_runner =
        query::QueryRunner::with_arc_registry_and_provider(fetcher, provider, registry.clone())
            .with_cutters(cutters)
            .with_mutator(mutator)
            .with_collection_truncator(db::DbCollectionTruncator::new_arc(database.clone()))
            .with_acp(document_acp.clone())
            .with_lens_store(database.lens_store().clone())
            .with_query_limits(query_limits)
            .with_introspection_cache(introspection_cache)
            .with_deadline_pool(pool.clone());
    #[cfg(not(target_arch = "wasm32"))]
    let query_runner = match &compiled_queries {
        Some(handle) => query_runner.with_sagax(handle.runtime().clone()),
        None => query_runner,
    };
    let query_runner = if let Some(timeout) = query_timeout {
        query_runner.with_query_timeout(timeout_secs(timeout))
    } else {
        query_runner
    };
    // Wire the SE remote query transport so this node can act as an SE query
    // OWNER, fanning encrypted_<Collection> queries to replicators (#976).
    #[cfg(feature = "p2p")]
    let query_runner = match p2p_setup
        .as_ref()
        .and_then(|setup| setup.se_transport.clone())
    {
        Some(se_transport) => query_runner.with_se_transport(se_transport),
        None => query_runner,
    };
    #[cfg(feature = "p2p")]
    let query_runner = match &extras.access_hooks {
        Some(hooks) => hooks.apply(query_runner),
        None => query_runner,
    };

    // GraphQL requests run on the database's worker pool, routed there once
    // at the boundary.
    let query_runner = Arc::new(query_runner);
    // The HTTP server's document routes, as `defradb start` serves them.
    #[cfg(feature = "http")]
    let rest: Arc<dyn query::rest::RestOperations> =
        Arc::new(query::rest::RestOperationsImpl::new(query_runner.clone()));
    let runner = query::pooled::PooledExecutor::wrap(query_runner, pool.as_ref());

    let local_zanzibar_store = acp_setup.local_zanzibar_store.clone();
    #[cfg(feature = "vera")]
    let vera_acp = acp_setup.vera_acp.clone();
    #[cfg(all(feature = "vera", not(target_arch = "wasm32")))]
    let redrive = acp_setup.redrive;
    #[cfg(feature = "embedded-vera")]
    let embedded_vera_trust = acp_setup
        .embedded_vera
        .as_ref()
        .map(|vera| {
            vera.home_trust_root().map(|home| crate::EmbeddedVeraTrust {
                chain_id: vera.chain_id(),
                home,
            })
        })
        .transpose()?;
    #[cfg(feature = "embedded-vera")]
    let embedded_vera_rpc_addr = acp_setup
        .embedded_vera
        .as_ref()
        .and_then(|vera| vera.rpc_addr());
    #[cfg(feature = "embedded-vera")]
    let embedded_vera = acp_setup.embedded_vera;
    database.set_dac_policies(acp_setup.dac_policies);
    let schema_ops = db_impls::DbSchemaOps::new(database.clone(), query_limits, registry.clone());
    let acp_ops = acp_ops::DbAcpOps::new(database.clone(), registry.clone(), document_acp.clone());
    let acp_ops = match relationship_lookup_timeout {
        Some(timeout) => acp_ops.with_relationship_lookup_timeout(timeout),
        None => acp_ops,
    };
    let acp_ops: Arc<dyn acp_ops::AcpOps> = Arc::new(acp_ops);
    // Started last: nothing after this point fails, so a failed build
    // never leaves a task holding the store open. The vector sweep rebuilds
    // HNSW graphs and merges DiskANN pending inserts; without it a DiskANN
    // index never merges.
    #[cfg(not(target_arch = "wasm32"))]
    let background_tasks = Arc::new(BackgroundTasks::new([
        crate::background_tasks::Background::from(database.clone().start_vector_rebuild_task()),
        crate::background_tasks::Background::from(database.clone().start_downsample_task()),
        crate::background_tasks::Background::from(database.clone().start_owed_work()),
    ]));
    #[cfg(all(test, not(target_arch = "wasm32")))]
    let prolly_reclaim = Arc::new(crate::background_tasks::ReclaimLifecycle::default());
    #[cfg(not(target_arch = "wasm32"))]
    {
        use storage::stores::prolly_nodes::{reclaim_every, NODES_PER_SWEEP};
        let store = Arc::clone(database.store());
        #[cfg(test)]
        let lifecycle = Arc::clone(&prolly_reclaim);
        background_tasks.push(workers::spawn_background(
            database.pool(),
            "prolly::reclaim",
            move || async move {
                #[cfg(test)]
                let _lifetime = lifecycle.start();
                let _ =
                    reclaim_every(store, std::time::Duration::from_secs(60), NODES_PER_SWEEP).await;
            },
        ));
    }
    #[cfg(not(target_arch = "wasm32"))]
    if let Some(replay) = database.clone().start_parked_replay() {
        background_tasks.push(replay);
    }
    #[cfg(all(feature = "vera", not(target_arch = "wasm32")))]
    if let Some(gate) = redrive {
        background_tasks.push(database.start_refused_create_cleanup(Arc::clone(&gate)));
        background_tasks.push(workers::spawn_background(
            database.pool(),
            "acp::redrive_owed",
            move || crate::owed_drainer::redrive(gate),
        ));
    }
    #[cfg(all(feature = "p2p", not(target_arch = "wasm32")))]
    if p2p_setup.is_some() {
        background_tasks.push(registry.start_peer_transaction_cleanup());
    }
    // The sweep holds the registry, and through it the database and its
    // pool: held anywhere but the shutdown set, a node dropped without
    // shutdown would keep its pool's threads and the store alive forever.
    #[cfg(not(target_arch = "wasm32"))]
    if let Some(cleanup) = extras.transaction_cleanup {
        tracing::info!(
            max_idle_age_secs = cleanup.max_idle_age.as_secs(),
            sweep_interval_secs = cleanup.sweep_interval.as_secs(),
            "Transaction idle cleanup worker enabled"
        );
        background_tasks.push(
            registry.start_stale_transaction_cleanup(cleanup.max_idle_age, cleanup.sweep_interval),
        );
    }
    let block_ops = db_impls::DbBlockOps::new(
        database.clone(),
        document_acp.clone(),
        registry.clone(),
        node_query_identity.clone(),
    );

    // Started once nothing else can fail, as the background tasks are: a
    // resumed build holds the database until it stops.
    database.start_resumed_index_backfills();

    // One gate for the node's HTTP API and its P2P RPC, so a purge from either
    // reaches the same handler.
    #[cfg(not(target_arch = "wasm32"))]
    let purge = crate::purge::PurgeGate::new(extras.purge_handler, extras.development);
    #[cfg(feature = "p2p")]
    let mut application_topics = None;
    #[cfg(feature = "p2p")]
    let local_peer_id = p2p_setup
        .as_ref()
        .map(|setup| defra_pinc::PeerId::new(setup.local_peer_id.clone()));
    #[cfg(feature = "p2p")]
    if let Some(setup) = p2p_setup.as_mut() {
        setup
            .rpc
            .open(defra_p2p_adapter::rpc::RpcService {
                database: database.clone(),
                executor: runner.clone(),
                client: Arc::new(db::DbClient::new(
                    registry.clone(),
                    document_acp.clone(),
                    query_limits,
                )),
                p2p: setup.manage_controller.clone(),
                local_peer_id: setup.local_peer_id.clone(),
                signed_writes_only: remote_acp,
                collection_management: extras.collection_management,
                query_limits,
                // As the node's own HTTP server is given: no options.
                node_options: None,
                node_identity_did: node_identity_did.clone(),
                backup_limits: extras.backup_limits,
                purge: {
                    #[cfg(not(target_arch = "wasm32"))]
                    let gate: Option<
                        Arc<dyn db::client::serve::PurgeOperations>,
                    > = Some(purge.clone());
                    #[cfg(target_arch = "wasm32")]
                    let gate = None;
                    gate
                },
            })
            .await;
        // Only now, with NAC wired and the node able to serve them, does the
        // node dial its bootstrap peers. A bootstrap peer that cannot be
        // reached does not stop the node, as in Go: the node starts and the
        // peer can be connected later.
        if let Some(connect) = setup.connect_bootstrap.take() {
            connect();
        }
    }
    #[cfg(feature = "p2p")]
    let p2p = p2p_setup.map(|setup| {
        application_topics = setup.application_topics;
        setup.system
    });
    #[cfg(all(feature = "managed-p2p", not(feature = "p2p")))]
    let p2p: Option<Arc<crate::ManagedP2PSystem>> = None;

    #[cfg(not(target_arch = "wasm32"))]
    let compiled_queries = compiled_queries.map(|queries| {
        #[cfg(feature = "p2p")]
        if let (Some(topics), Some(network)) = (&application_topics, &network) {
            if let Some(ends) = queries.share() {
                background_tasks.push(defra_p2p_adapter::spawn_compiled_query_sharing(
                    topics.clone(),
                    ends,
                    network.edge(),
                ));
            }
        }
        let (runtime, task) = queries.into_task();
        if let Some(task) = task {
            background_tasks.push(task);
        }
        runtime
    });

    let node_signs = !identity_only;
    let shutdown_started = Arc::new(AtomicBool::new(false));
    #[cfg(feature = "p2p")]
    let stream_node = Arc::new(crate::NodeHandle::new(
        Arc::clone(&runner),
        node_signs,
        node_identity_did.clone(),
        node_query_identity.clone(),
        network.as_ref().map(|network| network.requests().clone()),
        Arc::clone(&shutdown_started),
        local_peer_id.unwrap_or_else(|| defra_pinc::PeerId::new(String::new())),
    ));

    Ok(Node {
        database,
        txn_registry: registry,
        nac_manager,
        local_zanzibar_store,
        #[cfg(feature = "vera")]
        vera_acp,
        query_limits,
        runner,
        #[cfg(feature = "http")]
        rest,
        event_bus,
        schema_ops,
        block_ops,
        acp_ops,
        document_acp,
        embedding_config,
        node_identity_did,
        node_signs,
        node_query_identity,
        _signing_key_hold: signing_key_hold,
        network,
        pool,
        #[cfg(feature = "embedded-vera")]
        embedded_vera,
        #[cfg(feature = "embedded-vera")]
        embedded_vera_trust,
        #[cfg(feature = "embedded-vera")]
        embedded_vera_rpc_addr,
        remote_acp,
        #[cfg(not(target_arch = "wasm32"))]
        transaction_stats,
        #[cfg(not(target_arch = "wasm32"))]
        background_tasks,
        #[cfg(not(target_arch = "wasm32"))]
        compiled_queries,
        #[cfg(all(test, not(target_arch = "wasm32")))]
        prolly_reclaim,
        #[cfg(feature = "p2p")]
        _stream_node_stop: crate::stream_protocols::StopOnDrop {
            stopped: Arc::clone(&shutdown_started),
            peer: p2p.as_ref().map(Arc::downgrade).unwrap_or_default(),
        },
        #[cfg(feature = "managed-p2p")]
        p2p,
        #[cfg(feature = "p2p")]
        stream_node,
        #[cfg(feature = "p2p")]
        application_topics,
        #[cfg(not(target_arch = "wasm32"))]
        purge,
        #[cfg(not(target_arch = "wasm32"))]
        wipe_target: extras.wipe_target,
        shutdown_started,
        shutdown_finished: AtomicBool::new(false),
        shutdown_failure: OnceCell::new(),
        shutdown_notify: Notify::new(),
        #[cfg(feature = "otel")]
        telemetry: crate::single_slot(extras.telemetry),
    })
}

/// The identity that owns node access control when it is enabled at startup:
/// the `explicit` owner, the identity starting the node as Go's `start`
/// takes it, or else the node identity, which must hold a local key. Not
/// enabled, there is none, whatever owner was named.
fn nac_owner(
    enabled: bool,
    explicit: Option<&str>,
    node_identity_did: &Option<String>,
    has_local_key: bool,
) -> Result<Option<identity::Did>> {
    if !enabled {
        return Ok(None);
    }
    if let Some(owner) = explicit {
        return identity::Did::new(owner)
            .map(Some)
            .map_err(Error::InvalidNodeAcpIdentity);
    }
    let owner = node_identity_did
        .as_deref()
        .ok_or(Error::NodeAcpNeedsIdentity)
        .and_then(|did| identity::Did::new(did).map_err(Error::InvalidNodeAcpIdentity))?;
    // The database's node DID is the DID of the local key, so the owner holds
    // one exactly when the node has a local key.
    if !has_local_key {
        return Err(Error::NodeAcpNeedsLocalKey);
    }
    Ok(Some(owner))
}

/// `result`, after closing `database` when it is an error: a build that
/// fails leaves nothing holding the store open.
async fn close_on_error<T>(database: &Arc<db::DB>, result: Result<T>) -> Result<T> {
    if result.is_err() {
        if let Err(error) = database.close().await {
            tracing::warn!(%error, "failed to close database after a failed build");
        }
    }
    result
}

pub(crate) trait AssembleCallback:
    FnOnce(&workers::Pool) -> Result<Arc<storage::RegolithStore>>
{
}

impl<CallbackImplementation> AssembleCallback for CallbackImplementation where
    CallbackImplementation: FnOnce(&workers::Pool) -> Result<Arc<storage::RegolithStore>> + ?Sized
{
}

#[cfg(test)]
#[path = "nac_owner_tests.rs"]
mod nac_owner_tests;
