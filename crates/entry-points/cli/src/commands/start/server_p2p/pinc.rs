//! The pinc peer: direct connections on `net.pinc_bind_addr` (loopback
//! unless set, as Go) and `net.pinc_bind_port`, the extra addresses
//! `net.pinc_public_addrs` lists, inbound admission from
//! `net.pinc_allowed_peers`, topics through the hubs `net.pinc_hubs` names,
//! at most `net.pinc_max_connections` sessions with peers, and a dial of
//! each of `net.peers` at start.

use std::sync::Arc;

use tracing::{info, warn};

use super::super::node::{Node, P2PTasks};
use super::P2PSetup;
use crate::config::Config;
use crate::error::Result;

impl Node {
    /// The pinc endpoint `config` describes: its bind, its public addresses,
    /// the peers it admits, the hubs it names and its session limit, plus the
    /// certificate it trusts beside the system's roots for a `wss://` hub
    /// carrier. Split out of [`Node::setup_pinc_p2p`] so a test can read the
    /// endpoint the CLI start path would build, without starting a node.
    pub(crate) fn pinc_endpoint_config(
        config: &Config,
        seed: zeroize::Zeroizing<[u8; 32]>,
        bind: std::net::SocketAddr,
        node_identity: Option<Arc<identity::RawIdentity>>,
    ) -> defra_pinc::PincEndpointConfig {
        let mut endpoint = defra_pinc::PincEndpointConfig::new(seed, bind);
        endpoint.block_sync_timeout =
            std::time::Duration::from_secs(config.net.p2p_block_sync_timeout);
        endpoint.public_addrs = config.net.pinc_public_addrs.clone();
        endpoint.node_identity = node_identity;
        endpoint.allowlist = if config.net.pinc_allowed_peers.is_empty() {
            defra_pinc::PincAllowlistConfig::AcceptAll
        } else {
            defra_pinc::PincAllowlistConfig::Explicit(
                config.net.pinc_allowed_peers.iter().cloned().collect(),
            )
        };
        endpoint.hubs = config.net.pinc_hubs.clone();
        endpoint.hub_ca = config.net.pinc_hub_ca.clone();
        endpoint.max_connections = config.net.pinc_max_connections;
        endpoint
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) async fn setup_pinc_p2p(
        store: Arc<storage::DynStore>,
        database: Arc<db::DB<storage::DynStore>>,
        event_bus: Arc<dyn events::Bus>,
        config: &Config,
        peer_seed: Option<zeroize::Zeroizing<[u8; 32]>>,
        node_identity: Option<Arc<identity::RawIdentity>>,
        se_key: Option<[u8; 32]>,
        document_acp: Arc<dyn acp::DocumentACP>,
        edge: &edge::Edge,
    ) -> Result<P2PSetup> {
        info!("Initializing P2P network (pinc)");
        let bind = config.net.pinc_bind();
        if !bind.ip().is_loopback() && config.net.pinc_allowed_peers.is_empty() {
            warn!(%bind, "the pinc endpoint is reachable from other hosts and net.pinc_allowed_peers is empty: any peer may connect");
        }
        let seed = match peer_seed {
            Some(seed) => seed,
            None => defra_pinc::generate_seed()?,
        };
        let endpoint = Self::pinc_endpoint_config(config, seed, bind, node_identity);
        // Without a hub topics reach no peer, which matters only to a node
        // configured to have some: a peerless node starts quietly.
        match (endpoint.hubs.is_empty(), config.net.peers.is_empty()) {
            (true, false) => warn!("net.pinc_hubs names no hub: topic broadcasts and the KMS key exchange reach no peer"),
            (true, true) => info!("net.pinc_hubs names no hub: topic broadcasts and the KMS key exchange reach no peer"),
            (false, _) => {}
        }
        let mut peer_config =
            defra_p2p_adapter::PincPeerConfig::new(endpoint, document_acp, edge.clone());
        peer_config.sync = Self::sync_config(config);
        peer_config.access_mode = Self::access_mode(config);
        // A node in Vera mode holds replicated documents to the registrations
        // Vera certifies, refuses unsigned ones and registers what it owes.
        peer_config.strict_replicated_doc_access = config.acp.document_type.is_vera();
        if peer_config.strict_replicated_doc_access {
            info!("Replicated documents are held to Vera's registrations (strict access)");
        }
        peer_config.max_merge_depth = config.datastore.max_merge_depth;
        peer_config.retry_schedule = config.retry_schedule()?;
        peer_config.rebroadcast_on_merge = config.net.p2p_rebroadcast_on_merge;
        let peer =
            defra_p2p_adapter::PincPeer::start(store, database, event_bus, peer_config).await?;
        info!(
            "pinc transport initialized, peer ID: {}",
            peer.local_peer_id
        );

        if let Some(key) = se_key {
            if let Err(e) =
                peer.replication
                    .broadcast_mutator
                    .set_se_options(db::merge::BroadcastSeOptions {
                        encryption_key: Some(zeroize::Zeroizing::new(key.to_vec())),
                        identity_pubkey: None,
                    })
            {
                warn!(error = %e, "failed to set searchable encryption options on broadcast mutator");
            }
            peer.replication
                .merge_handler_inner
                .set_se_enc_key(key.to_vec());
        }
        let se_transport =
            se_key.map(|key| peer.se_query_transport(db::merge::filled_se_key_handle(key, None)));

        let connect_bootstrap = defra_p2p_adapter::bootstrap_dials(
            Arc::clone(&peer.ops),
            edge.clone(),
            config.net.peers.clone(),
        );
        Ok(P2PSetup {
            p2p_tasks: Some(P2PTasks {
                peer: peer.shutdown.clone(),
            }),
            mutator: peer.replication.broadcast_mutator.clone(),
            http_adapter: Some(Arc::clone(&peer.ops)),
            txn_broadcaster: Some(Arc::clone(&peer.replication.txn_broadcaster)),
            kms_transport: Some(peer.kms_transport.clone() as Arc<dyn kms::KeyTransport>),
            wire_kms: Some(Box::new(peer.kms_binder())),
            local_peer_id: peer.local_peer_id.clone(),
            se_transport,
            manage_hooks: Some(peer.manage.hooks.clone()),
            manage_controller: Some(Arc::clone(&peer.ops)),
            manage_correlator: Some(peer.manage.correlator.clone()),
            manage_query_correlator: Some(peer.manage.query_correlator.clone()),
            manage_requester: Some(Arc::clone(&peer.manage.requester)),
            connect_bootstrap: Some(connect_bootstrap),
            application_topics: Some(peer.application_topics.clone()),
        })
    }
}
