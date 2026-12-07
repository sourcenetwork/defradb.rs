//! Document ACP over a Vera node this node runs in its own process.

use std::sync::Arc;

use crate::node_acp::{verified_acp_setup, DocumentAcpSetup};
use crate::{EmbeddedVeraConfig, Error, Result};

/// Starts the Vera node, then builds document ACP on its in-process
/// transport. The node is returned with the setup and stopped by
/// [`Node::shutdown`](crate::Node::shutdown); a setup that fails after the
/// node started drops it, which tells it to stop.
///
/// The provider trusts the consensus key of the deployment this process
/// created or reopened, and verifies every receipt, proof and header against
/// it as it does over the network. Once the node stops, by shutdown or on
/// its own, its transport refuses every call, so a decision that was not
/// asked before fails. Document ACP remembers a decision under the verified
/// state it was read at and may repeat it while that state is fresh, which
/// is at most the light client's freshness limit after the node stopped.
pub(crate) async fn start(
    config: &EmbeddedVeraConfig,
    event_bus: Option<Arc<dyn events::Bus>>,
    edge: &edge::Edge,
    store: Arc<storage::RegolithStore>,
) -> Result<DocumentAcpSetup> {
    let node = vera_embedded::HostedNode::start_serving(
        vera_embedded::HostConfig {
            transport: config.transport.clone(),
            data_dir: config.data_dir.clone(),
            deployment: config.deployment.clone(),
            device: config.device.clone(),
            listen: config.listen,
            dialable: config.dialable,
            start_deadline: config.start_deadline,
            stop_deadline: config.stop_deadline,
        },
        config.rpc_listen,
        edge,
    )
    .await?;
    let threads = node.threads();
    tracing::info!(
        chain_id = node.chain_id(),
        persistent_threads = threads.persistent(),
        max_threads = threads.max(),
        "embedded Vera node started"
    );
    let worker = {
        let (directory, keyring, deployment) = (
            config.worker_dir.clone(),
            Arc::clone(&config.keyring),
            node.chain_id(),
        );
        edge.spawn_blocking(move || {
            vera::vera_rs::NativeWorker::open_with_keyring(&directory, keyring, deployment)
        })
        .await
        .map_err(Error::EdgeRuntime)?
        .map_err(Error::VeraProvider)?
    };
    let transport = Arc::new(node.transport(config.tuning.request_timeout));
    let consensus_key = node.consensus_key();
    let tuning = &config.tuning;
    let provider = match &config.actor {
        crate::EmbeddedVeraActor::Secp256k1Key(key) => {
            vera::VeraRsProvider::with_transport(
                transport.clone(),
                transport,
                consensus_key,
                vera::vera_rs::GenesisSource::Hosted(node.genesis_id()),
                key,
                worker,
                tuning,
                event_bus,
                edge,
            )
            .await
        }
        crate::EmbeddedVeraActor::Signer(signer) => {
            vera::VeraRsProvider::with_signer(
                transport.clone(),
                transport,
                consensus_key,
                vera::vera_rs::GenesisSource::Hosted(node.genesis_id()),
                Arc::clone(signer),
                worker,
                tuning,
                event_bus,
                edge,
            )
            .await
        }
    };
    let provider = Arc::new(provider.map_err(Error::VeraProvider)?);
    let mut setup = verified_acp_setup(provider, edge, config.tuning.request_timeout, store);
    setup.embedded_vera = Some(node);
    Ok(setup)
}
