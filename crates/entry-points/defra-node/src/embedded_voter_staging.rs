//! Read-only startup for validator enrollment on a paired Vera backup.

use std::{future::Future, pin::Pin};

use crate::{EmbeddedVeraConfig, EmbeddedVeraDevice, EmbeddedVeraTransport, Error, Result};

type EnrollmentCall<'backup, T> = Pin<Box<dyn Future<Output = vera_embedded::Result<T>> + 'backup>>;

/// A call on the started backup with its holder route, finality pins and tuning.
trait EnrollmentOperation<T>:
    for<'backup> FnOnce(
    &'backup vera_embedded::HostedNode,
    &'backup str,
    Option<&'backup crate::Mldsa65FinalityConfig>,
    &'backup vera::AcpTuning,
) -> EnrollmentCall<'backup, T>
{
}

impl<Operation, T> EnrollmentOperation<T> for Operation where
    Operation: for<'backup> FnOnce(
        &'backup vera_embedded::HostedNode,
        &'backup str,
        Option<&'backup crate::Mldsa65FinalityConfig>,
        &'backup vera::AcpTuning,
    ) -> EnrollmentCall<'backup, T>
{
}

/// Start only the configured Vera backup, verify enrollment inputs, and stage its local key.
pub async fn stage_embedded_backup_voter(
    config: EmbeddedVeraConfig,
    key_id: Option<[u8; 32]>,
) -> Result<vera_embedded::StagedVoterKey> {
    with_backup(config, |backup, holder, finality, tuning| {
        Box::pin(backup.stage_voter_key(holder, finality, tuning, key_id))
    })
    .await
}

/// Read the enrollment inputs for the stable registry identity using a paired backup.
pub async fn embedded_backup_validator_enrollment(
    config: EmbeddedVeraConfig,
) -> Result<vera_embedded::ValidatorEnrollmentContext> {
    with_backup(config, |backup, holder, finality, tuning| {
        Box::pin(backup.validator_enrollment_context(holder, finality, tuning))
    })
    .await
}

async fn with_backup<T>(
    config: EmbeddedVeraConfig,
    operation: impl EnrollmentOperation<T>,
) -> Result<T> {
    let EmbeddedVeraTransport::PairedBackup {
        transport,
        finality,
    } = config.transport
    else {
        return Err(Error::VeraProvider(vera::ProviderError::Config(
            "voter key staging requires a paired Vera backup".into(),
        )));
    };
    if !matches!(&config.device, EmbeddedVeraDevice::Backup { .. }) {
        return Err(Error::VeraProvider(vera::ProviderError::Config(
            "voter key staging requires an embedded backup role".into(),
        )));
    }
    let holder = transport.proof_rpc.clone().ok_or_else(|| {
        Error::VeraProvider(vera::ProviderError::Config(
            "the paired backup has no active Vera proof route".into(),
        ))
    })?;
    let pin = finality
        .as_ref()
        .map(|finality| vera_embedded::Mldsa65ActivationPin {
            epoch: finality.activation_epoch,
            scheme: finality.scheme,
            commitment: finality.activation_commitment.into(),
            archive: Some(vera_embedded::Mldsa65EvidenceArchive {
                url: holder.clone(),
                through_epoch: finality.required_through,
            }),
        });
    let network = crate::network::NodeEdge::start(None, true)?.expect("backup needs an edge");
    let result = async {
        let backup = vera_embedded::HostedNode::start_serving_with_finality(
            vera_embedded::HostConfig {
                data_dir: config.data_dir,
                deployment: config.deployment,
                device: config.device,
                transport,
                listen: config.listen,
                dialable: config.dialable,
                start_deadline: config.start_deadline,
                stop_deadline: config.stop_deadline,
            },
            None,
            pin,
            network.edge(),
        )
        .await?;
        let staged = operation(&backup, &holder, finality.as_ref(), &config.tuning).await;
        let stopped = backup.stop().await;
        Ok(staged.and_then(|staged| stopped.map(|_| staged))?)
    }
    .await;
    network.drain().await;
    network.stop_owned().await;
    result
}
