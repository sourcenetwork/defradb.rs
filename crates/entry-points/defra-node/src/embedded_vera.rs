//! Document ACP over a Vera node this node runs in its own process.

use std::sync::Arc;

use crate::node_acp::{verified_acp_setup, DocumentAcpSetup};
use crate::{EmbeddedVeraConfig, EmbeddedVeraTransport, Error, Result};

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
    let transport = match &config.transport {
        EmbeddedVeraTransport::Provided(transport)
        | EmbeddedVeraTransport::PairedBackup { transport, .. }
        | EmbeddedVeraTransport::RetiredBackup { transport, .. } => transport.clone(),
        EmbeddedVeraTransport::PairedActive { transport, .. } => {
            if !matches!(
                &config.device,
                crate::EmbeddedVeraDevice::Active {
                    switching: Some(_),
                    ..
                }
            ) || config.rpc_listen.is_none()
                || transport.device.is_none()
                || transport.device_anchor.is_none()
            {
                return Err(Error::VeraProvider(vera::ProviderError::Config(
                    "a paired active Vera node requires switching, device credentials, and an RPC listener".into(),
                )));
            }
            let validator = match &transport.validator {
                Some(seed) => seed.clone(),
                None => {
                    let keyring = Arc::clone(&config.keyring);
                    edge.spawn_blocking(move || validator_transport_seed(keyring.as_ref(), false))
                        .await
                        .map_err(Error::EdgeRuntime)??
                }
            };
            vera_embedded::HostTransport {
                validator: Some(validator),
                allow_backups: true,
                ..transport.clone()
            }
        }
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
    let (pins, use_remote_archive) = match &config.transport {
        EmbeddedVeraTransport::PairedBackup { finality, .. } => (finality.as_ref(), true),
        EmbeddedVeraTransport::RetiredBackup { finality, .. }
        | EmbeddedVeraTransport::PairedActive { finality, .. } => (Some(finality), false),
        _ => (None, false),
    };
    let mut route = match &config.transport {
        EmbeddedVeraTransport::PairedBackup { .. }
        | EmbeddedVeraTransport::RetiredBackup { .. } => {
            Some(transport.proof_rpc.clone().ok_or_else(|| {
                Error::VeraProvider(vera::ProviderError::Config(
                    "a paired backup requires an RPC route to the active device".into(),
                ))
            })?)
        }
        _ => None,
    };
    let finality_pin = pins.map(|pins| vera_embedded::Mldsa65ActivationPin {
        epoch: pins.activation_epoch,
        scheme: pins.scheme,
        commitment: pins.activation_commitment.into(),
        archive: route.as_ref().filter(|_| use_remote_archive).map(|url| {
            vera_embedded::Mldsa65EvidenceArchive {
                url: url.clone(),
                through_epoch: pins.required_through,
            }
        }),
    });
    let mut host = vera_embedded::HostConfig {
        transport,
        data_dir: config.data_dir.clone(),
        deployment: config.deployment.clone(),
        device: config.device.clone(),
        listen: config.listen,
        dialable: config.dialable,
        start_deadline: config.start_deadline,
        stop_deadline: config.stop_deadline,
    };
    let paired_active = matches!(
        &config.transport,
        EmbeddedVeraTransport::PairedActive { .. }
    );
    if paired_active {
        let candidate = host.clone();
        let pin = finality_pin
            .clone()
            .expect("paired active Vera has a finality pin");
        if let Some((backup, certified_rpc)) = edge
            .spawn_blocking(move || candidate.recover_retired_backup(pin))
            .await
            .map_err(Error::EdgeRuntime)??
        {
            host = backup;
            route = Some(certified_rpc);
        }
    }
    let node = vera_embedded::HostedNode::start_serving_with_finality(
        host,
        config.rpc_listen,
        finality_pin,
        edge,
    )
    .await?;
    if paired_active && route.is_none() {
        let address = node.rpc_addr().ok_or_else(|| {
            Error::VeraProvider(vera::ProviderError::Config(
                "the paired active Vera node has no bound RPC listener".into(),
            ))
        })?;
        route = Some(local_rpc_url(address));
    }
    let finality = route.clone().zip(pins);
    let node = if let Some((url, _)) = &finality {
        let endpoint = vera::vera_rs::HybridRpcEndpoint::new(url, node.genesis_id().into())
            .map_err(|error| vera::ProviderError::Config(error.to_string()))
            .map_err(Error::VeraProvider)?;
        node.restore_hybrid_rpc(endpoint.clone()).await?;
        node.with_hybrid_rpc(endpoint)
    } else {
        node
    };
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
    let rpc: Arc<dyn vera::vera_rs::RpcTransport> = match (route, node.hybrid_rpc()) {
        (_, Some(endpoint)) => Arc::new(
            transport.with_submission_relay(
                vera::vera_rs::VeraRsClient::hybrid_http_transport(
                    endpoint.clone(),
                    config.tuning.request_timeout,
                    edge,
                )
                .map_err(Error::VeraProvider)?,
            ),
        ),
        (Some(url), None) => Arc::new(
            transport.with_submission_relay(
                vera::vera_rs::VeraRsClient::http_transport(
                    url,
                    config.tuning.request_timeout,
                    edge,
                )
                .map_err(Error::VeraProvider)?,
            ),
        ),
        (None, None) => transport.clone(),
    };
    let consensus_key = node.consensus_key();
    let tuning = &config.tuning;
    let local_finality = if finality.is_none() {
        let data = config.data_dir.clone();
        edge.spawn_blocking(move || local_finality(&data))
            .await
            .map_err(Error::EdgeRuntime)??
    } else {
        None
    };
    let provider = match (finality, local_finality, &config.actor) {
        (Some((url, pins)), None, actor) => {
            let signer = embedded_signer(actor)?;
            let endpoint = node
                .hybrid_rpc()
                .expect("pinned paired node has a shared endpoint");
            let archive = Arc::new(
                vera_embedded::VeraClient::new(url)
                    .with_hybrid_endpoint(endpoint.clone())
                    .map_err(|error| vera::ProviderError::Config(error.to_string()))
                    .map_err(Error::VeraProvider)?,
            );
            vera::VeraRsProvider::with_live_transition_archive(
                rpc,
                transport,
                archive,
                consensus_key,
                node.genesis_id(),
                pins,
                signer,
                worker,
                tuning,
                event_bus,
                edge,
            )
            .await
        }
        (None, Some(verifier), actor) => {
            vera::VeraRsProvider::with_live_verifier(
                rpc,
                transport,
                Arc::new(verifier),
                embedded_signer(actor)?,
                worker,
                tuning,
                event_bus,
                edge,
            )
            .await
        }
        (None, None, crate::EmbeddedVeraActor::Secp256k1Key(key)) => {
            vera::VeraRsProvider::with_transport(
                rpc,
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
        (None, None, crate::EmbeddedVeraActor::Signer(signer)) => {
            vera::VeraRsProvider::with_signer(
                rpc,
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
        (Some(_), Some(_), _) => {
            unreachable!("a paired backup uses its configured remote proof source")
        }
    };
    let provider = Arc::new(provider.map_err(Error::VeraProvider)?);
    let mut setup = verified_acp_setup(provider, edge, config.tuning.request_timeout, store);
    setup.embedded_vera = Some(node);
    Ok(setup)
}

fn local_rpc_url(mut address: std::net::SocketAddr) -> String {
    use std::net::{Ipv4Addr, Ipv6Addr, SocketAddr};
    match address {
        SocketAddr::V4(ref mut address) if address.ip().is_unspecified() => {
            address.set_ip(Ipv4Addr::LOCALHOST);
        }
        SocketAddr::V6(ref mut address) if address.ip().is_unspecified() => {
            address.set_ip(Ipv6Addr::LOCALHOST);
        }
        _ => {}
    }
    format!("http://{address}")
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

fn local_finality(
    directory: &std::path::Path,
) -> Result<Option<vera_embedded::Mldsa65LiveFinality>> {
    use vera_embedded::{
        BlockId, Mldsa65EvidenceStore, Mldsa65LiveFinality, Mldsa65ScheduleAnchor,
    };
    let failed = |error: &dyn std::fmt::Display| {
        Error::VeraProvider(vera::ProviderError::Config(format!(
            "embedded Vera finality: {error}"
        )))
    };
    let Some(pin) =
        vera_embedded::read_mldsa65_activation_pin(directory).map_err(|error| failed(&error))?
    else {
        return Ok(None);
    };
    let genesis =
        vera_embedded::read_solo_public_genesis(directory).map_err(|error| failed(&error))?;
    Ok(Some(Mldsa65LiveFinality::from_local_pin(
        Mldsa65ScheduleAnchor {
            genesis: BlockId(genesis.genesis_id.into()),
            historical_key: genesis.consensus_key,
            epoch_length: genesis.blocks_per_epoch,
            activation_commitment: pin.commitment,
        },
        pin.epoch,
        Mldsa65EvidenceStore::new(directory.join("committee-evidence")),
    )))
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

#[cfg(test)]
mod tests {
    use super::local_rpc_url;

    #[test]
    fn the_incumbent_uses_a_local_url_for_a_wildcard_listener() {
        assert_eq!(
            local_rpc_url("0.0.0.0:8050".parse().unwrap()),
            "http://127.0.0.1:8050"
        );
        assert_eq!(
            local_rpc_url("[::]:8050".parse().unwrap()),
            "http://[::1]:8050"
        );
    }
}
