//! HTTP and PG server initialization helpers for Node startup.

mod node_options;

use std::net::SocketAddr;
use std::sync::Arc;

use tracing::info;

use self::node_options::sanitized_node_options;
use super::node::Node;
use super::server_acp::DocumentAcpSetup;
use super::server_query::QueryRunnerSetup;
use crate::config::{AcpDocumentType, Config};
use crate::error::{Error, Result};
use identity::Did;

pub(super) struct HttpServerArgs<'a> {
    pub(super) database: Arc<db::DB>,
    pub(super) config: &'a Config,
    pub(super) event_bus: Arc<dyn events::Bus>,
    pub(super) query_setup: &'a QueryRunnerSetup,
    pub(super) client: Arc<dyn db::Client>,
    pub(super) p2p_adapter: Option<Arc<dyn defra_p2p_adapter::P2POperations>>,
    pub(super) manage_requester: Option<Arc<dyn defra_p2p_adapter::ManageRequester>>,
    pub(super) nac_adapter: Option<Arc<defra_http::nac_adapter::NacAdapter>>,
    pub(super) user_did: Option<&'a Did>,
    /// What `node/options` reports, [`sanitized_options`].
    pub(super) node_options: Arc<serde_json::Map<String, serde_json::Value>>,
    pub(super) node_identity_did: Option<String>,
    pub(super) purge: Arc<dyn db::client::serve::PurgeOperations>,
    pub(super) edge: edge::Edge,
}

/// The DID the node's HTTP API signs anonymous requests with, and the remote
/// signer it is when one is registered.
fn signing_dids(
    user_did: Option<&Did>,
    node_identity_did: Option<&str>,
) -> (Option<String>, Option<String>) {
    let remote_signer_did = defra_core::signing::find_remote_signer_did();
    let signing_did = remote_signer_did
        .clone()
        .or_else(|| user_did.map(ToString::to_string))
        .or_else(|| node_identity_did.map(str::to_owned));
    (remote_signer_did, signing_did)
}

/// The options the node reports of itself to every API that serves them, with
/// every secret redacted.
pub(super) fn sanitized_options(
    config: &Config,
    user_did: Option<&Did>,
    node_identity_did: Option<&str>,
) -> Result<serde_json::Map<String, serde_json::Value>> {
    let (_, signing_did) = signing_dids(user_did, node_identity_did);
    Ok(sanitized_node_options(
        config,
        user_did.is_some(),
        node_identity_did.is_some(),
        signing_did.is_some() && config.signs_blocks()?,
    ))
}

/// The GraphQL parsing and filter evaluation limits `config` sets.
pub(super) fn query_limits(config: &Config) -> query::QueryLimits {
    query::QueryLimits {
        max_query_depth: config.api.query_max_depth,
        max_query_width: config.api.query_max_width,
        max_filter_depth: config.api.query_max_filter_depth,
        max_fragment_nesting: config.api.query_max_fragment_nesting,
        max_join_rows: config.api.query_max_join_rows,
    }
}

impl Node {
    /// The node's client API, which every server it runs translates to.
    pub(super) fn core_client(
        config: &Config,
        query_setup: &QueryRunnerSetup,
        acp_setup: &DocumentAcpSetup,
    ) -> Arc<dyn db::Client> {
        let client = db::DbClient::new(
            query_setup.registry.clone(),
            acp_setup.document_acp.clone(),
            query_limits(config),
        );
        if config.acp.document_type == AcpDocumentType::None {
            Arc::new(client.without_document_acp())
        } else {
            Arc::new(client)
        }
    }

    pub(super) fn build_http_server(args: HttpServerArgs<'_>) -> Result<defra_http::Server> {
        let HttpServerArgs {
            database,
            config,
            event_bus,
            query_setup,
            client,
            p2p_adapter,
            manage_requester,
            nac_adapter,
            user_did,
            node_options,
            node_identity_did,
            purge,
            edge,
        } = args;

        let api_address: SocketAddr =
            config
                .api
                .address
                .parse()
                .map_err(|e: std::net::AddrParseError| {
                    Error::InvalidApiAddress(config.api.address.clone(), e.to_string())
                })?;

        let query_limits = query_limits(config);

        let signs_blocks = config.signs_blocks()?;
        let server_config = defra_http::ServerConfig {
            address: api_address,
            allowed_origins: config.api.allowed_origins.clone(),
            max_body_size: config.api.max_body_size,
            max_schema_size: config.api.max_schema_size,
            max_backup_size: config.api.max_backup_size,
            request_timeout: config.api.request_timeout,
            commit_timeout_ms: config.api.commit_timeout_ms,
            max_concurrent_requests: config.api.max_concurrent_requests,
            no_signing: !signs_blocks,
            query_limits,
        };

        let mut server = defra_http::Server::from_arc_with_config(
            query_setup.runner.clone(),
            server_config,
            edge,
        )
        .with_rest_arc(query_setup.rest_ops.clone());

        let (remote_signer_did, signing_did) = signing_dids(user_did, node_identity_did.as_deref());
        server = server
            .with_node_options_arc(node_options)
            .with_purge_arc(purge);
        if let Some(did) = node_identity_did {
            server = server.with_node_identity_did(did);
        }
        if let Some(did) = signing_did {
            info!(
                signing_did = %did,
                remote_signer_fallback = remote_signer_did.is_some(),
                "Configured HTTP signing fallback identity"
            );
            server = server.with_signing_fallback_did(did);
        }

        if let Some(adapter) = &p2p_adapter {
            server = server.with_p2p_arc(adapter.clone());
            info!("P2P HTTP endpoints enabled");
        }

        if let Some(requester) = &manage_requester {
            server = server.with_manage_arc(requester.clone());
            info!("P2P remote management requester enabled");
        }

        if let Some(adapter) = &nac_adapter {
            server = server
                .with_nac_arc(adapter.clone() as Arc<dyn defra_http::router::NodeAcpOperations>);
            info!("NAC HTTP endpoints enabled");
        } else {
            info!("NAC disabled (use --node-acp-enable to enable)");
        }

        server = server.with_client_arc(client);
        if config.acp.document_type != AcpDocumentType::None {
            info!("Document ACP HTTP endpoints enabled");
        } else {
            info!("Document ACP disabled (use --document-acp-type to enable)");
        }
        info!("Schema, view, dump, encrypted index, backup and block HTTP endpoints enabled");

        server = server
            .with_collection_lookup_arc(defra_http::collection_lookup::DbCollections::new_arc(
                database.clone(),
            ))
            .with_collection_management(true);
        info!("Collection management HTTP endpoints enabled");
        info!("Index HTTP endpoints enabled");

        server = server.with_storage_stats(database.clone());

        server = server.with_event_bus_arc(event_bus);
        info!("Subscription event bus enabled");

        // The data-path routes run on the database's worker pool.
        server = server.with_pool(database.pool().cloned());
        // A local document ACP is the node's own store: its routes run on the
        // pool; a remote one is reached through the network.
        if config.acp.document_type == AcpDocumentType::Local {
            server = server.with_local_acp();
        }

        info!(
            "HTTP server configured on {} with REST endpoints enabled",
            api_address
        );

        Ok(server)
    }

    #[cfg(feature = "postgres")]
    pub(super) async fn build_pg_server(
        client: Arc<dyn db::Client>,
        config: &Config,
        query_setup: &QueryRunnerSetup,
        edge: &edge::Edge,
    ) -> Result<Option<pg_compat::PgServer>> {
        if config.api.pg_address.is_empty() {
            if config.api.pg_require_tls {
                tracing::warn!("api.pg_require_tls is set but api.pg_address is empty; no Postgres endpoint runs");
            }
            return Ok(None);
        }

        let pg_addr: SocketAddr =
            config
                .api
                .pg_address
                .parse()
                .map_err(|e: std::net::AddrParseError| {
                    Error::InvalidApiAddress(config.api.pg_address.clone(), e.to_string())
                })?;

        let pg_schema_manager: Arc<dyn pg_compat::SchemaManager> =
            Arc::new(crate::pg_schema::PgSchema(client));

        let mut server = pg_compat::PgServer::new(
            pg_addr,
            query_setup.runner.clone(),
            query_setup.collection_provider.clone(),
            Some(pg_schema_manager),
            edge.clone(),
        )
        .with_join_memory_bytes(config.api.pg_join_memory_bytes)
        .require_tls(config.api.pg_require_tls);
        if config.api.tls_enabled() {
            server = server
                .with_tls(&config.api.pubkey_path, &config.api.privkey_path)
                .await
                .map_err(|e| Error::InvalidConfig(format!("Postgres TLS: {e}")))?;
        }
        Ok(Some(server))
    }
}
