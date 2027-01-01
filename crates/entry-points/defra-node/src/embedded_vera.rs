//! Document ACP over a Vera node this node runs in its own process.

use std::sync::Arc;

use futures::future::{select, Either};

use crate::node_acp::{verified_acp_setup, DocumentAcpSetup};
use crate::{EmbeddedVeraConfig, EmbeddedVeraTransport, Error, Result};

/// Starts the Vera node, then builds document ACP on its in-process
/// transport. The node is returned with the setup and stopped by
/// [`Node::shutdown`](crate::Node::shutdown); a setup that fails after the
/// node started drops it, which tells it to stop.
///
/// The provider trusts the home this process created or reopened, from its
/// genesis record, and verifies every receipt, proof and header under the
/// home's committees as it does over the network. Once the node stops, by shutdown or on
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
    let node = open_embedded_vera_host(config, edge).await?;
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
    // Boxed: the provider future is large and held across the startup race in
    // a node build that already nests deep on the stack.
    let provider = Box::pin(vera::VeraRsProvider::with_transition(
        transport.clone(),
        transport,
        node.home_trust()?,
        embedded_signer(&config.actor)?,
        worker,
        &config.tuning,
        event_bus,
        edge,
    ));
    // The former holder can learn the certified successor while ACP is still
    // waiting for a fresh header. Return the term refusal so the caller can
    // reopen the host as a backup.
    let startup = {
        match select(std::pin::pin!(node.superseded_at_start()), provider).await {
            Either::Left((superseded, _)) => Err(superseded),
            Either::Right((provider, _)) => Ok(provider),
        }
    };
    let provider = match startup {
        Err(certificate) => {
            tracing::debug!(
                term = certificate.change().term,
                "embedded Vera startup discovered a successor"
            );
            let superseded = node.prepare_superseded_restart(certificate).await;
            if let Err(stop) = node.stop().await {
                tracing::warn!(
                    error = %stop,
                    "embedded Vera node did not stop after startup found a successor"
                );
            }
            return Err(Error::EmbeddedVera(superseded.into()));
        }
        Ok(provider) => Arc::new(provider.map_err(Error::VeraProvider)?),
    };
    let mut setup = verified_acp_setup(provider, edge, config.tuning.request_timeout, store);
    setup.embedded_vera = Some(node);
    Ok(setup)
}

/// Build the embedded Vera [`vera_embedded::HostConfig`] for `config`.
async fn build_embedded_vera_host_config(
    config: &EmbeddedVeraConfig,
    edge: &edge::Edge,
) -> Result<vera_embedded::HostConfig> {
    let transport = match &config.transport {
        EmbeddedVeraTransport::Provided(transport) => transport.clone(),
        EmbeddedVeraTransport::KeyringValidator {
            create,
            allow_backups,
        } => {
            let keyring = Arc::clone(&config.keyring);
            let create = *create;
            let validator = edge
                .spawn_blocking(move || validator_transport_seed(keyring.as_ref(), create))
                .await
                .map_err(Error::EdgeRuntime)??;
            vera_embedded::HostTransport {
                validator: Some(validator),
                allow_backups: *allow_backups,
                ..Default::default()
            }
        }
    };
    Ok(vera_embedded::HostConfig {
        transport,
        data_dir: config.data_dir.clone(),
        deployment: config.deployment.clone(),
        device: config.device.clone(),
        listen: config.listen,
        dialable: config.dialable,
        start_deadline: config.start_deadline,
        stop_deadline: config.stop_deadline,
    })
}

/// Open the embedded Vera host without opening DefraDB or serving document ACP.
async fn open_embedded_vera_host(
    config: &EmbeddedVeraConfig,
    edge: &edge::Edge,
) -> Result<vera_embedded::HostedNode> {
    let host = build_embedded_vera_host_config(config, edge).await?;
    Ok(vera_embedded::HostedNode::start_serving(host, config.rpc_listen, edge).await?)
}

/// An existing embedded home opened for term recovery before starting the database.
pub struct EmbeddedVeraRecovery {
    host: vera_embedded::HostedNode,
}

impl EmbeddedVeraRecovery {
    /// Open an existing backup for offline recovery of a lost active device, or
    /// reopen an already certified successor using its local keys.
    ///
    /// For a backup role this skips asking the active device even if it is
    /// still up, so a takeover cuts from this backup's own newest block and
    /// voids anything the active device finalized after it; use this only when
    /// the active device is lost. The recovery host exposes no HTTP RPC. The
    /// caller owns the network runtime.
    pub async fn open(config: &EmbeddedVeraConfig, edge: &edge::Edge) -> Result<Self> {
        if !matches!(
            &config.device,
            crate::EmbeddedVeraDevice::Backup {
                switching: Some(_),
                ..
            } | crate::EmbeddedVeraDevice::Active {
                record: Some(_),
                switching: Some(_),
                ..
            }
        ) {
            return Err(Error::EmbeddedVeraRecoveryRequiresHome);
        }
        let mut config = config.clone();
        config.rpc_listen = None;
        if let EmbeddedVeraTransport::KeyringValidator { create, .. } = &mut config.transport {
            *create = false;
        }
        let host_config = build_embedded_vera_host_config(&config, edge).await?;
        let host = vera_embedded::HostedNode::start_offline_recovery(host_config, edge).await?;
        Ok(Self { host })
    }

    /// The device that provides and applies a certified recovery cut.
    pub fn host(&self) -> &vera_embedded::HostedNode {
        &self.host
    }

    /// Stop the host before releasing the caller's store lock.
    pub async fn close(self) -> Result<()> {
        Ok(self.host.stop().await?)
    }
}

fn embedded_signer(
    actor: &crate::EmbeddedVeraActor,
) -> Result<Arc<dyn vera::vera_rs::DelegationSigner>> {
    match actor {
        crate::EmbeddedVeraActor::Secp256k1Key(key) => {
            let signer = vera::vera_rs::Secp256k1Signer::from_slice(key).map_err(|error| {
                Error::VeraProvider(vera::ProviderError::Config(error.to_string()))
            })?;
            Ok(Arc::new(signer))
        }
        crate::EmbeddedVeraActor::Signer(signer) => Ok(Arc::clone(signer)),
    }
}

/// Read the existing embedded validator transport seed from protected custody.
pub fn read_embedded_validator_transport_key(
    keyring: &dyn keyring::Keyring,
) -> Result<vera_embedded::TransportSeed> {
    validator_transport_seed(keyring, false)
}

fn validator_transport_seed(
    keyring: &dyn keyring::Keyring,
    create: bool,
) -> Result<vera_embedded::TransportSeed> {
    const NAME: &str = "vera-validator-transport-v1";
    let seed = match keyring.get(NAME) {
        Err(keyring::Error::NotFound(_)) if create => {
            let seed = vera_embedded::TransportSeed::generate()
                .map_err(|_| Error::EmbeddedVeraTransportEntropy)?;
            match keyring.create(NAME, seed.encode().as_ref()) {
                Ok(()) => return Ok(seed),
                Err(keyring::Error::AlreadyExists(_)) => keyring.get(NAME),
                Err(error) => Err(error),
            }
        }
        other => other,
    }
    .map_err(Error::EmbeddedVeraTransportKey)?;
    let bytes = seed
        .as_slice()
        .try_into()
        .map_err(|_| Error::EmbeddedVeraTransportSeed)?;
    Ok(vera_embedded::TransportSeed::new(zeroize::Zeroizing::new(
        bytes,
    )))
}
