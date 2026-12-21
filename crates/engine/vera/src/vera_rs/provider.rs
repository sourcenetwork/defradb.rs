use std::future::Future;
use std::num::NonZeroU64;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use crate::provider::{
    AcpLightClientStatus, ActorRelationshipQuery, AssignmentQuery, CertifiedAssignments,
    ObjectRegistration, ProviderError, ProviderPolicyInfo, SubjectRef, VeraProvider,
};
use crate::tuning::AcpTuning;
use acp_light_client::{
    AcpLightClient, AcpTransport, FollowedSchedule, FreshnessPolicy, HttpWsTransport,
    ObjectRegistration as LightObjectRegistration,
};
use alloy_primitives::{Bytes, FixedBytes, B256};
use alloy_sol_types::SolCall;
use async_trait::async_trait;
use commonware_codec::DecodeExt as _;
use events::{AcpCacheInvalidatedData, AcpHeightAdvancedData, Bus, Message};
use vera_client::administration::{
    Mldsa65EvidenceStore, Mldsa65LiveFinality, Mldsa65ScheduleAnchor,
};
use vera_client::VeraClient;
use vera_domain::{BlockId, ConsensusPublicKey, FinalityTrust, Mldsa65TransitionTrust, ModuleId};
use vera_modules::acp::types::PolicyRecord;
use vera_modules::vera::command_keys::{command_key_record_key, CommandKeyRecord};

use super::abi::{IAcp, ACP_ADDRESS};
use super::bearer;
use super::client::{HttpTransport, VeraRsClient};
use super::did_spelling;
use super::follow::{Follow, HolderTrust, ProviderChain, ReadScope};
use super::header_catchup::NetworkHeaders;
use super::policy_cmd;
#[cfg(test)]
use super::provider_commands::resolve_registered_or_passthrough_bearer_token;
use super::provider_commands::{
    holds_registered_key, resolve_registered_or_passthrough_bearer_token_as,
};
use super::receipt_wait::Fallback;
use super::request_digest;
use super::signer::{admission, DelegationSigner, Secp256k1Signer};
use super::transport::RpcTransport;
use super::worker::NativeWorker;

mod assignments;
#[cfg(test)]
mod audience_tests;
mod bound_registration;
mod create_policy;
mod exact_relationship;
mod foreign;
mod genesis;
mod lineage;
mod owed_request;
mod reach;
#[cfg(test)]
#[path = "provider/recovery_tests.rs"]
mod recovery_tests;
mod registration_list;
mod sealed_bulletin;
#[cfg(test)]
mod signer_tests;
mod submission;
mod term_read;
mod terms;
#[cfg(test)]
mod transport_tests;
pub(super) mod verified;

pub use foreign::{ForeignProvider, HomeStateListener};
pub use genesis::GenesisSource;
pub use sealed_bulletin::{
    SealedBulletinCommand, SealedBulletinConfirmation, SealedBulletinError, SealedBulletinFence,
    SealedBulletinPublication,
};
use terms::Follower;
use verified::{verified, ProofReadError};

pub struct VeraRsProvider {
    light_client: Arc<AcpLightClient>,
    /// The finality the provider verifies receipts and revisions under.
    trust: HolderTrust,
    client: Arc<VeraRsClient>,
    worker: Arc<regolith::sync::Mutex<NativeWorker>>,
    /// Where the provider stands with the deployment's terms.
    follower: Arc<Follower>,
    worker_did: String,
    view_journal_id: acp::ViewJournalId,
    actor_did: String,
    deployment: u64,
    /// The deployment's genesis identity: configured, given by the hosted
    /// node, or once the light client has proven the first block.
    genesis_id: Arc<regolith::sync::OnceCell<[u8; 32]>>,
    signer: Arc<dyn DelegationSigner>,
    sync_timeout: Duration,
    /// Longest wait between two asks for a receipt with no new header.
    receipt_fallback: Arc<Fallback>,
    light_client_observability: Arc<AtomicU64>,
    _light_client_observer: edge::Service,
    edge: edge::Edge,
}

fn check_worker_binding_revision(
    holder: (u64, u64, BlockId),
    record: (u64, u64, BlockId),
) -> crate::Result<()> {
    let (holder_height, holder_term, holder_id) = holder;
    let (record_height, record_term, record_id) = record;
    if record_height < holder_height
        || record_term != holder_term
        || (record_height == holder_height && record_id != holder_id)
    {
        return Err(ProviderError::Unavailable(
            "Vera worker binding is not from the holder's finalized branch".into(),
        ));
    }
    Ok(())
}

/// What a policy record of `id` says, once its bytes are the record of that
/// ID.
fn policy_info(id: &str, bytes: Option<&[u8]>) -> crate::Result<Option<ProviderPolicyInfo>> {
    let Some(bytes) = bytes else {
        return Ok(None);
    };
    let record: PolicyRecord = serde_json::from_slice(bytes)
        .map_err(|e| ProviderError::Query(format!("policy JSON: {e}")))?;
    if record.policy.id.as_str() != id {
        return Err(ProviderError::Query(
            "policy record identity mismatch".into(),
        ));
    }
    Ok(Some(ProviderPolicyInfo {
        id: id.to_owned(),
        name: record.policy.name,
        raw_policy: Some(record.raw_policy),
    }))
}

/// Why text is not a deployment's consensus public key.
#[derive(Debug, thiserror::Error)]
pub enum ConsensusKeyError {
    /// The text is not hex.
    #[error("{0}")]
    Hex(#[from] hex::FromHexError),
    /// The bytes are not a consensus public key.
    #[error("{0}")]
    Key(#[from] commonware_codec::Error),
}

/// The consensus public key `encoded` spells in hex, with or without `0x`;
/// [`ProviderError::ConsensusKey`] says why it is not one.
pub fn decode_consensus_key(encoded: &str) -> crate::Result<ConsensusPublicKey> {
    Ok(consensus_key(encoded)?)
}

fn consensus_key(encoded: &str) -> Result<ConsensusPublicKey, ConsensusKeyError> {
    let bytes = hex::decode(encoded.strip_prefix("0x").unwrap_or(encoded))?;
    Ok(ConsensusPublicKey::decode(bytes)?)
}

fn trusted_key(encoded: &str) -> crate::Result<ConsensusPublicKey> {
    consensus_key(encoded)
        .map_err(|e| ProviderError::Config(format!("invalid trusted consensus key: {e}")))
}

/// Operator-provisioned finality pins and the local evidence journal.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Mldsa65FinalityConfig {
    /// Checkpoint commitment obtained with the deployment configuration.
    pub activation_commitment: [u8; 32],
    /// Signature scheme of the activation committee, provisioned with the
    /// commitment, which binds it.
    pub scheme: vera_domain::CommitteeScheme,
    /// First epoch certified by ML-DSA.
    pub activation_epoch: NonZeroU64,
    /// Epoch length from authenticated genesis settings.
    pub epoch_length: NonZeroU64,
    /// Minimum committee epoch required to start serving access decisions.
    pub required_through: NonZeroU64,
    /// Directory in which verified certificate evidence survives restarts.
    pub evidence_dir: PathBuf,
}

impl Mldsa65FinalityConfig {
    /// Restore the pinned finality schedule using a read-only archive connection.
    pub async fn restore_live_verifier(
        &self,
        archive: Arc<VeraClient>,
        historical_key: &str,
        genesis: [u8; 32],
        timeout: Duration,
    ) -> crate::Result<Arc<Mldsa65LiveFinality>> {
        if self.required_through < self.activation_epoch {
            return Err(ProviderError::Config(
                "required ML-DSA epoch precedes activation".into(),
            ));
        }
        if self
            .required_through
            .get()
            .checked_mul(self.epoch_length.get())
            .is_none()
        {
            return Err(ProviderError::Config(
                "required ML-DSA epoch exceeds the block height range".into(),
            ));
        }
        let anchor = Mldsa65ScheduleAnchor {
            genesis: BlockId(genesis.into()),
            epoch_length: self.epoch_length,
            historical_key: trusted_key(historical_key)?,
            activation_commitment: self.activation_commitment.into(),
        };
        let evidence = Mldsa65EvidenceStore::new(self.evidence_dir.clone());
        let recovery = edge::compat(async {
            archive
                .restore_mldsa65_from_archive(
                    &evidence,
                    &anchor,
                    self.activation_epoch.get(),
                    self.required_through.get(),
                )
                .await
        });
        let trust = nuclei::time::timeout(timeout, recovery)
            .await
            .map_err(|_| {
                ProviderError::Config("ML-DSA finality evidence recovery timed out".into())
            })?
            .map_err(|error| ProviderError::Config(format!("ML-DSA finality evidence: {error}")))?;
        Ok(Arc::new(Mldsa65LiveFinality::new(trust, archive, evidence)))
    }
}

enum FinalitySource {
    Legacy(Box<ConsensusPublicKey>),
    /// The live schedule, and the client it reads committee evidence
    /// through when the provider was given it.
    Live(Arc<Mldsa65LiveFinality>, Option<Arc<VeraClient>>),
    /// A pinned schedule that follows committee rotations through the
    /// node's own committee evidence, in memory.
    Followed(Arc<FollowedSchedule>),
}

/// Who a provider acts as: a secp256k1 key it is given, or a signer for a key
/// held elsewhere.
enum Actor<'a> {
    Key(&'a [u8]),
    Signer(Arc<dyn DelegationSigner>),
}

impl Actor<'_> {
    fn signer(self) -> crate::Result<Arc<dyn DelegationSigner>> {
        match self {
            Self::Key(private_key) => Secp256k1Signer::from_slice(private_key)
                .map(|signer| Arc::new(signer) as Arc<dyn DelegationSigner>)
                .map_err(Into::into),
            Self::Signer(signer) => Ok(signer),
        }
    }
}

impl VeraRsProvider {
    /// A provider of the node at `rpc_url`, reached over HTTP and, for
    /// finalized headers, the WebSocket at the same address. Its connections,
    /// light client observer and worker calls run on `edge`.
    #[allow(clippy::too_many_arguments)]
    pub async fn new(
        rpc_url: String,
        trusted_consensus_key: &str,
        genesis: GenesisSource,
        private_key: &[u8],
        worker: NativeWorker,
        tuning: &AcpTuning,
        event_bus: Option<Arc<dyn Bus>>,
        edge: &edge::Edge,
    ) -> crate::Result<Self> {
        // A bad key is reported before either client is built.
        trusted_key(trusted_consensus_key)?;
        let acp = NetworkHeaders {
            inner: Arc::new(
                HttpWsTransport::new(&rpc_url, &crate::ws_url::ws_url(&rpc_url))
                    .map_err(|e| ProviderError::Config(format!("light client: {e}")))?,
            ),
            timeout: tuning.request_timeout,
            edge: edge.clone(),
        };
        let rpc = HttpTransport::new(rpc_url, tuning.request_timeout, edge)?;
        Self::with_transport(
            Arc::new(rpc),
            Arc::new(acp),
            trusted_consensus_key,
            genesis,
            private_key,
            worker,
            tuning,
            event_bus,
            edge,
        )
        .await
    }

    /// As [`new`](Self::new), for an actor whose key `signer` holds.
    #[allow(clippy::too_many_arguments)]
    pub async fn new_with_signer(
        rpc_url: String,
        trusted_consensus_key: &str,
        genesis: GenesisSource,
        signer: Arc<dyn DelegationSigner>,
        worker: NativeWorker,
        tuning: &AcpTuning,
        event_bus: Option<Arc<dyn Bus>>,
        edge: &edge::Edge,
    ) -> crate::Result<Self> {
        trusted_key(trusted_consensus_key)?;
        let acp = NetworkHeaders {
            inner: Arc::new(
                HttpWsTransport::new(&rpc_url, &crate::ws_url::ws_url(&rpc_url))
                    .map_err(|e| ProviderError::Config(format!("light client: {e}")))?,
            ),
            timeout: tuning.request_timeout,
            edge: edge.clone(),
        };
        let rpc = HttpTransport::new(rpc_url, tuning.request_timeout, edge)?;
        Self::with_signer(
            Arc::new(rpc),
            Arc::new(acp),
            trusted_consensus_key,
            genesis,
            signer,
            worker,
            tuning,
            event_bus,
            edge,
        )
        .await
    }

    /// As [`with_transition`](Self::with_transition), over HTTP and a
    /// WebSocket at `rpc_url`, as [`new`](Self::new) reaches its node: for a
    /// home, whose finality a consensus key does not verify.
    #[allow(clippy::too_many_arguments)]
    pub async fn new_with_trust(
        rpc_url: String,
        trust: Mldsa65TransitionTrust,
        signer: Arc<dyn DelegationSigner>,
        worker: NativeWorker,
        tuning: &AcpTuning,
        event_bus: Option<Arc<dyn Bus>>,
        edge: &edge::Edge,
    ) -> crate::Result<Self> {
        let acp = NetworkHeaders {
            inner: Arc::new(
                HttpWsTransport::new(&rpc_url, &crate::ws_url::ws_url(&rpc_url))
                    .map_err(|e| ProviderError::Config(format!("light client: {e}")))?,
            ),
            timeout: tuning.request_timeout,
            edge: edge.clone(),
        };
        let rpc = HttpTransport::new(rpc_url, tuning.request_timeout, edge)?;
        Self::with_transition(
            Arc::new(rpc),
            Arc::new(acp),
            trust,
            signer,
            worker,
            tuning,
            event_bus,
            edge,
        )
        .await
    }

    /// Restore a pinned, mixed-era finality schedule before serving ACP.
    #[allow(clippy::too_many_arguments)]
    pub async fn new_with_transition(
        rpc_url: String,
        historical_key: &str,
        genesis: [u8; 32],
        config: &Mldsa65FinalityConfig,
        signer: Arc<dyn DelegationSigner>,
        worker: NativeWorker,
        tuning: &AcpTuning,
        event_bus: Option<Arc<dyn Bus>>,
        edge: &edge::Edge,
    ) -> crate::Result<Self> {
        let acp = HttpWsTransport::new(&rpc_url, &crate::ws_url::ws_url(&rpc_url))
            .map_err(|error| ProviderError::Config(format!("light client: {error}")))?;
        let rpc = HttpTransport::new(rpc_url.clone(), tuning.request_timeout, edge)?;
        Self::with_live_transition(
            Arc::new(rpc),
            Arc::new(acp),
            &rpc_url,
            historical_key,
            genesis,
            config,
            signer,
            worker,
            tuning,
            event_bus,
            edge,
        )
        .await
    }

    /// Restore the pinned schedule from an evidence archive while using the
    /// caller's transports for submissions, receipt reads, and ACP proofs.
    #[allow(clippy::too_many_arguments)]
    pub async fn with_live_transition(
        rpc: Arc<dyn RpcTransport>,
        acp: Arc<dyn AcpTransport>,
        archive_url: &str,
        historical_key: &str,
        genesis: [u8; 32],
        config: &Mldsa65FinalityConfig,
        signer: Arc<dyn DelegationSigner>,
        worker: NativeWorker,
        tuning: &AcpTuning,
        event_bus: Option<Arc<dyn Bus>>,
        edge: &edge::Edge,
    ) -> crate::Result<Self> {
        Self::with_live_transition_archive(
            rpc,
            acp,
            Arc::new(VeraClient::new(archive_url)),
            historical_key,
            genesis,
            config,
            signer,
            worker,
            tuning,
            event_bus,
            edge,
        )
        .await
    }

    /// Use the caller’s archive client for committee proof recovery and refresh.
    #[allow(clippy::too_many_arguments)]
    pub async fn with_live_transition_archive(
        rpc: Arc<dyn RpcTransport>,
        acp: Arc<dyn AcpTransport>,
        archive: Arc<VeraClient>,
        historical_key: &str,
        genesis: [u8; 32],
        config: &Mldsa65FinalityConfig,
        signer: Arc<dyn DelegationSigner>,
        worker: NativeWorker,
        tuning: &AcpTuning,
        event_bus: Option<Arc<dyn Bus>>,
        edge: &edge::Edge,
    ) -> crate::Result<Self> {
        let verifier = config
            .restore_live_verifier(
                archive.clone(),
                historical_key,
                genesis,
                tuning.receipt_timeout,
            )
            .await?;
        Self::with_live_finality(
            rpc,
            acp,
            verifier,
            Some(archive),
            signer,
            worker,
            tuning,
            event_bus,
            edge,
        )
        .await
    }

    /// Verify embedded proofs with a live verifier rooted in the deployment's pinned schedule.
    #[allow(clippy::too_many_arguments)]
    pub async fn with_live_verifier(
        rpc: Arc<dyn RpcTransport>,
        acp: Arc<dyn AcpTransport>,
        verifier: Arc<Mldsa65LiveFinality>,
        signer: Arc<dyn DelegationSigner>,
        worker: NativeWorker,
        tuning: &AcpTuning,
        event_bus: Option<Arc<dyn Bus>>,
        edge: &edge::Edge,
    ) -> crate::Result<Self> {
        Self::with_live_finality(
            rpc, acp, verifier, None, signer, worker, tuning, event_bus, edge,
        )
        .await
    }

    #[allow(clippy::too_many_arguments)]
    async fn with_live_finality(
        rpc: Arc<dyn RpcTransport>,
        acp: Arc<dyn AcpTransport>,
        verifier: Arc<Mldsa65LiveFinality>,
        archive: Option<Arc<VeraClient>>,
        signer: Arc<dyn DelegationSigner>,
        worker: NativeWorker,
        tuning: &AcpTuning,
        event_bus: Option<Arc<dyn Bus>>,
        edge: &edge::Edge,
    ) -> crate::Result<Self> {
        let genesis = GenesisSource::Configured(verifier.genesis().0 .0);
        Self::connect(
            rpc,
            acp,
            FinalitySource::Live(verifier, archive),
            genesis,
            Actor::Signer(signer),
            worker,
            tuning,
            event_bus,
            edge,
        )
        .await
    }

    /// A provider that reaches the node through the transports it is given:
    /// `rpc` carries submissions and receipt reads, `acp` the light client's
    /// proof reads and finalized headers. Neither is trusted: every receipt,
    /// proof and header is checked against `trusted_consensus_key`.
    #[allow(clippy::too_many_arguments)]
    pub async fn with_transport(
        rpc: Arc<dyn RpcTransport>,
        acp: Arc<dyn AcpTransport>,
        trusted_consensus_key: &str,
        genesis: GenesisSource,
        private_key: &[u8],
        worker: NativeWorker,
        tuning: &AcpTuning,
        event_bus: Option<Arc<dyn Bus>>,
        edge: &edge::Edge,
    ) -> crate::Result<Self> {
        Self::connect(
            rpc,
            acp,
            FinalitySource::Legacy(Box::new(trusted_key(trusted_consensus_key)?)),
            genesis,
            Actor::Key(private_key),
            worker,
            tuning,
            event_bus,
            edge,
        )
        .await
    }

    /// As [`with_transport`](Self::with_transport), for an actor whose key
    /// `signer` holds. The provider builds each delegation token itself and
    /// sends one only when `signer`'s signature verifies under its DID's key.
    #[allow(clippy::too_many_arguments)]
    pub async fn with_signer(
        rpc: Arc<dyn RpcTransport>,
        acp: Arc<dyn AcpTransport>,
        trusted_consensus_key: &str,
        genesis: GenesisSource,
        signer: Arc<dyn DelegationSigner>,
        worker: NativeWorker,
        tuning: &AcpTuning,
        event_bus: Option<Arc<dyn Bus>>,
        edge: &edge::Edge,
    ) -> crate::Result<Self> {
        Self::connect(
            rpc,
            acp,
            FinalitySource::Legacy(Box::new(trusted_key(trusted_consensus_key)?)),
            genesis,
            Actor::Signer(signer),
            worker,
            tuning,
            event_bus,
            edge,
        )
        .await
    }

    /// Open a provider with the deployment's verified mixed-era finality schedule.
    ///
    /// Its pinned genesis and finality policy apply to headers, state proofs and receipts.
    /// Later committees are admitted from the node's committee evidence, each
    /// only when its predecessor certified it, and kept in memory. A home's
    /// revision of the newest certified term is accepted only when that
    /// term's holder signed it.
    #[allow(clippy::too_many_arguments)]
    pub async fn with_transition(
        rpc: Arc<dyn RpcTransport>,
        acp: Arc<dyn AcpTransport>,
        trust: Mldsa65TransitionTrust,
        signer: Arc<dyn DelegationSigner>,
        worker: NativeWorker,
        tuning: &AcpTuning,
        event_bus: Option<Arc<dyn Bus>>,
        edge: &edge::Edge,
    ) -> crate::Result<Self> {
        let genesis = GenesisSource::Configured(trust.genesis().0 .0);
        let schedule = Arc::new(FollowedSchedule::new(trust, acp.clone()));
        Self::connect(
            rpc,
            acp,
            FinalitySource::Followed(schedule),
            genesis,
            Actor::Signer(signer),
            worker,
            tuning,
            event_bus,
            edge,
        )
        .await
    }

    #[allow(clippy::too_many_arguments)]
    async fn connect(
        rpc: Arc<dyn RpcTransport>,
        acp: Arc<dyn AcpTransport>,
        finality: FinalitySource,
        genesis: GenesisSource,
        actor: Actor<'_>,
        worker: NativeWorker,
        tuning: &AcpTuning,
        event_bus: Option<Arc<dyn Bus>>,
        edge: &edge::Edge,
    ) -> crate::Result<Self> {
        AcpTuning::validate_trust_period(tuning.trust_period)?;
        let freshness = FreshnessPolicy {
            max_age: tuning.trust_period,
            ..FreshnessPolicy::default()
        };
        let genesis_id = Arc::new(regolith::sync::OnceCell::new());
        let live = match &finality {
            FinalitySource::Live(finality, archive) => Some((
                finality.clone() as Arc<dyn FinalityTrust + Send + Sync>,
                archive.clone(),
            )),
            FinalitySource::Followed(schedule) => Some((
                schedule.clone() as Arc<dyn FinalityTrust + Send + Sync>,
                None,
            )),
            FinalitySource::Legacy(_) => None,
        };
        let light_client = edge::compat(async {
            let named = match genesis {
                GenesisSource::Configured(id) | GenesisSource::Hosted(id) => Some(id),
                GenesisSource::Unnamed => {
                    tracing::warn!(
                        "no Vera genesis identifier is configured: after a switch of the \
                         deployment's active device every verified read fails until one is"
                    );
                    None
                }
            };
            if let Some(id) = named {
                let _ = genesis_id.set(id);
            }
            let followed = matches!(&finality, FinalitySource::Followed(_));
            let light_client = match finality {
                FinalitySource::Legacy(key) => match named {
                    Some(id) => AcpLightClient::for_deployment(
                        acp,
                        *key,
                        B256::from(id),
                        ROOT_BOUND_CACHE_STALENESS,
                        freshness,
                    ),
                    None => AcpLightClient::with_transport(
                        acp,
                        *key,
                        ROOT_BOUND_CACHE_STALENESS,
                        freshness,
                    ),
                }
                .map_err(|error| ProviderError::Config(format!("light client: {error}")))?,
                FinalitySource::Followed(schedule) => AcpLightClient::with_followed_schedule(
                    acp,
                    schedule,
                    ROOT_BOUND_CACHE_STALENESS,
                    freshness,
                )
                .map_err(|error| ProviderError::Config(format!("light client: {error}")))?,
                FinalitySource::Live(trust, _) => AcpLightClient::with_live_finality(
                    acp,
                    trust,
                    ROOT_BOUND_CACHE_STALENESS,
                    freshness,
                )
                .map_err(|error| ProviderError::Config(format!("light client: {error}")))?,
            };
            let light_client = Arc::new(light_client);
            verified::initial_state(&light_client, followed, tuning.receipt_timeout).await?;
            // A hosted node's identifier is its own genesis record's, and its
            // first block may already be pruned.
            let served = match genesis {
                GenesisSource::Hosted(_) => return Ok(light_client),
                GenesisSource::Configured(_) | GenesisSource::Unnamed => {
                    genesis::read(light_client.proof_client()).await
                }
            };
            match served {
                Ok(served) => match named {
                    Some(id) if id != served => {
                        return Err(ProviderError::Config(format!(
                            "the Vera node serves the deployment whose genesis is 0x{}, not \
                             the configured 0x{}",
                            hex::encode(served),
                            hex::encode(id)
                        )));
                    }
                    Some(_) => {}
                    None => {
                        let _ = genesis_id.set(served);
                    }
                },
                Err(error) => {
                    tracing::warn!(error = %error, "vera.rs genesis identity not proven at start")
                }
            }
            Ok::<_, ProviderError>(light_client)
        })
        .await?;
        let trust = match live {
            Some((finality, archive)) => HolderTrust::live(light_client.clone(), finality, archive),
            None => HolderTrust::unsigned(light_client.clone()),
        };
        let light_client_observability = Arc::new(AtomicU64::new(0));
        let receipt_fallback = Arc::new(Fallback::new(tuning.receipt_fallback));

        let client = Arc::new(VeraRsClient::with_transport(rpc));
        let signer = actor.signer()?;
        admission::actor_key(signer.as_ref())?;
        let actor_did = did_spelling::defra(signer.did()).into_owned();
        let worker_did = worker.did().to_owned();
        let view_journal_id = worker.journal_id();
        let deployment = worker.deployment_id();
        let mut worker = worker;
        if worker.has_staged_key() {
            let genesis = *genesis_id.get().ok_or_else(|| {
                ProviderError::Config(
                    "hybrid signing requires an authenticated Vera genesis".into(),
                )
            })?;
            // A backup can serve a certified absence from before the enrollment.
            // Require its binding proof to reach the holder's certified revision.
            let unavailable =
                |error: String| ProviderError::Unavailable(format!("Vera worker binding: {error}"));
            let head = client.holder_finalized_head(deployment).await?;
            let holder = trust
                .verified(&head)
                .await
                .map_err(|error| unavailable(error.to_string()))?;
            edge::compat(light_client.wait_for_height(holder.height, tuning.receipt_timeout))
                .await
                .map_err(|error| unavailable(error.to_string()))?;
            let key = command_key_record_key(worker.public_key());
            let response = edge::compat(light_client.read_current_record(ModuleId::Vera, &key))
                .await
                .map_err(|error| unavailable(error.to_string()))?;
            let record = trust
                .finalized_block(&response.revision)
                .map_err(|error| unavailable(error.to_string()))?;
            check_worker_binding_revision(
                (holder.height, holder.term, holder.id()),
                (record.height, record.term, record.id()),
            )?;
            if let Some(record) = response.record.value {
                let binding = CommandKeyRecord::decode(&record)
                    .map_err(|error| ProviderError::Unavailable(error.to_string()))?;
                worker = edge
                    .spawn_blocking(move || {
                        worker.activate_staged_key(genesis, binding)?;
                        Ok::<_, ProviderError>(worker)
                    })
                    .await
                    .map_err(|error| ProviderError::Unavailable(error.to_string()))??;
            }
        }
        let follow = Follow::from_journal(worker.confirmed());
        let worker = Arc::new(regolith::sync::Mutex::new(worker));
        let own = actor_did.clone();
        let follower = Arc::new(Follower {
            light_client: light_client.clone(),
            chain: ProviderChain {
                client: client.clone(),
                light_client: light_client.clone(),
                trust: trust.clone(),
                timeout: super::follow::replay_bound(
                    tuning.request_timeout,
                    tuning.receipt_timeout,
                ),
                fallback: receipt_fallback.clone(),
            },
            worker: worker.clone(),
            follow,
            bus: event_bus.clone(),
            sink: regolith::sync::OnceCell::new(),
            recovery: regolith::sync::OnceCell::new(),
            shared: std::sync::atomic::AtomicBool::new(false),
            holds_key: Box::new(move |did: &str| did == own || holds_registered_key(did)),
        });

        let _light_client_observer = edge.spawn_service(edge::compat(run_light_client_observer(
            light_client.clone(),
            light_client_observability.clone(),
            event_bus,
            genesis_id.clone(),
        )));

        let provider = Self {
            light_client,
            trust,
            client,
            worker,
            follower,
            worker_did,
            view_journal_id,
            actor_did,
            deployment,
            genesis_id,
            signer,
            sync_timeout: tuning.receipt_timeout,
            receipt_fallback,
            light_client_observability,
            _light_client_observer,
            edge: edge.clone(),
        };
        provider.follower.check_with(&provider).await;
        provider.recover_pending().await?;
        Ok(provider)
    }

    async fn stage_worker_key(
        &self,
        expected_generation: u64,
    ) -> crate::Result<vera_client::administration::CommandKeyChange> {
        let genesis = *self.genesis_id.get().ok_or_else(|| {
            ProviderError::Config("hybrid signing requires an authenticated Vera genesis".into())
        })?;
        let mut worker = nuclei::time::timeout(self.sync_timeout, self.worker.clone().lock_owned())
            .await
            .map_err(|error| ProviderError::Unavailable(error.to_string()))?;
        self.edge
            .spawn_blocking(move || worker.stage_hybrid_signing(genesis, expected_generation))
            .await
            .map_err(|error| ProviderError::Unavailable(error.to_string()))?
    }

    async fn read_worker_binding(
        &self,
        signer: &[u8; 48],
    ) -> crate::Result<acp_light_client::RecordResponse> {
        let key = command_key_record_key(signer);
        verified(self.light_client.header_chain(), || async {
            self.light_client
                .read_current_record(ModuleId::Vera, &key)
                .await
                .map_err(ProofReadError::from)
        })
        .await
        .map_err(|error| ProviderError::Unavailable(error.to_string()))
    }

    /// Whether the provider may decide and send now, and the term last
    /// checked: not while a switch of the deployment's active device is
    /// unchecked, nor once the node could not tell what one voided. A switch
    /// not yet checked is checked here, on the caller's task.
    async fn admitted(&self) -> crate::Result<u64> {
        match self.follower.admit() {
            Ok(epoch) => Ok(epoch),
            Err(_) => {
                self.follower.check_with(self).await;
                self.follower.admit()
            }
        }
    }

    /// Whether the provider may answer a read about `scope` now, and the
    /// epoch it answers at. A switch not yet checked is checked here, on the
    /// caller's task, unless requests it voided wait for this device to be
    /// active: a read they refuse is refused at once.
    async fn admitted_to_read(&self, scope: &ReadScope<'_>) -> crate::Result<u64> {
        match self.follower.admit_read(scope) {
            Ok(epoch) => Ok(epoch),
            Err(error) if self.follower.waits() => Err(error),
            Err(_) => {
                self.follower.check_with(self).await;
                self.follower.admit_read(scope)
            }
        }
    }

    /// The answer of `read`, about `scope`, served only when the provider is
    /// admitted before it and still admitted at the same checked term after
    /// it: a term certified, or checked, while the read was on its way may
    /// void the state it was answered at. A read so overtaken is asked again
    /// once the term is checked ([`term_read::at_one_term`]): the first
    /// revision of a new term may be the very one the read is answered at.
    async fn admitted_read<Value, Read, ReadFuture>(
        &self,
        scope: ReadScope<'_>,
        read: Read,
    ) -> crate::Result<Value>
    where
        Read: term_read::ReadAttempt<Value, ReadFuture>,
        ReadFuture: Future<Output = crate::Result<Value>>,
    {
        term_read::at_one_term(
            || self.admitted_to_read(&scope),
            |epoch| self.follower.still(epoch, &scope),
            read,
        )
        .await
    }

    /// How many waits for a receipt ended at
    /// [`AcpTuning::receipt_fallback`] rather than at a new finalized
    /// header, since the provider was built.
    pub fn receipt_fallbacks(&self) -> u64 {
        self.receipt_fallback.expired()
    }

    fn policy_id_to_bytes32(policy_id: &str) -> crate::Result<FixedBytes<32>> {
        vera_delegation::parse_policy_id(policy_id).map_err(Into::into)
    }
}

fn access_request(
    resource: &str,
    object_id: &str,
    permission: &str,
    actor_did: &str,
) -> crate::Result<acp_light_client::AccessRequest> {
    let actor = did_spelling::wire(actor_did)
        .parse()
        .map_err(|e| ProviderError::Query(format!("actor DID: {e}")))?;
    Ok(acp_light_client::AccessRequest {
        actor: acp_light_client::Actor(actor),
        operations: vec![acp_light_client::Operation {
            object: acp_light_client::Object {
                resource: resource.into(),
                id: object_id.into(),
            },
            permission: permission.into(),
        }],
    })
}

fn format_root(root: alloy_primitives::B256) -> String {
    format!("0x{}", hex::encode(root))
}

/// Reads the deployment's genesis identity into `known` unless it is there.
/// A read that fails leaves it unknown: request-bound delegations are then
/// checked without it, as by a provider that has none, and the light client
/// observer asks again at each new height.
async fn learn_genesis(
    light_client: &AcpLightClient,
    known: &regolith::sync::OnceCell<[u8; 32]>,
) -> crate::Result<()> {
    if known.get().is_none() {
        let _ = known.set(genesis::read(light_client.proof_client()).await?);
    }
    Ok(())
}

/// Maximum block-height delta before `AcpCache` treats an entry at the same
/// `module_state_root` as stale.
///
/// Header recency is already enforced by `FreshnessPolicy` on
/// `HeaderChain::fresh_state()`, and `AcpCache::get` checks exact
/// `module_state_root` equality (plus `current_height >= verified_height`),
/// while `invalidate_stale` evicts entries whenever the root changes. A small
/// height delta (such as 10 blocks) silently expires cached policies every
/// ~1.4 s on a 7-block/s cluster whenever empty blocks preserve the committed
/// state root.
const ROOT_BOUND_CACHE_STALENESS: u64 = u64::MAX;

/// How long the observer waits for the next height before it asks the
/// light client for its height again: a term that voids the head lowers the
/// height, so the one it waited for may be long in coming.
const NEXT_HEIGHT: Duration = Duration::from_secs(1);

async fn run_light_client_observer(
    light_client: Arc<AcpLightClient>,
    last_invalidation_height: Arc<AtomicU64>,
    event_bus: Option<Arc<dyn Bus>>,
    genesis: Arc<regolith::sync::OnceCell<[u8; 32]>>,
) {
    let mut next_height = 1u64;
    let mut previous_root = None;

    loop {
        let sync = match light_client.wait_for_height(next_height, NEXT_HEIGHT).await {
            Ok(sync) => sync,
            Err(error) => {
                tracing::trace!(error = %error, "ACP light client observer wait_for_height ended");
                next_height = light_client
                    .header_chain()
                    .latest_height()
                    .saturating_add(1);
                continue;
            }
        };

        if let Err(error) = learn_genesis(&light_client, &genesis).await {
            tracing::debug!(error = %error, "vera.rs genesis identity not yet proven");
        }
        let module_state_root = format_root(sync.module_state_root);
        if let Some(ref bus) = event_bus {
            bus.publish(Message::acp_height_advanced(AcpHeightAdvancedData {
                height: sync.height,
                module_state_root: module_state_root.clone(),
            }));
        }

        if let Some(previous_root_value) = previous_root {
            if previous_root_value != sync.module_state_root {
                let entries_invalidated = light_client
                    .cache()
                    .invalidate_stale(sync.module_state_root);
                last_invalidation_height.store(sync.height, Ordering::Relaxed);

                if let Some(ref bus) = event_bus {
                    bus.publish(Message::acp_cache_invalidated(AcpCacheInvalidatedData {
                        height: sync.height,
                        module_state_root: module_state_root.clone(),
                        previous_root: format_root(previous_root_value),
                        entries_invalidated,
                    }));
                }
            }
        }

        previous_root = Some(sync.module_state_root);
        next_height = sync.height.saturating_add(1);
    }
}

#[cfg_attr(not(target_arch = "wasm32"), async_trait)]
#[cfg_attr(target_arch = "wasm32", async_trait(?Send))]
impl VeraProvider for VeraRsProvider {
    /// A live policy may have public documents that were never registered:
    /// the ones whose signed first block states they have no owner. The
    /// provider tells an absent object from an archived one and a retired
    /// policy (`query_object_registration`), so those still fail closed, and
    /// the node's own record of the statement decides whether an absent one
    /// is public (`acp::unowned`).
    fn unregistered_documents_are_public(&self) -> bool {
        true
    }

    fn authorized_account(&self) -> String {
        self.worker_did.clone()
    }

    /// Nothing is archived after a delete commits: the node that deletes a
    /// document archives its object as an owed change staged in the
    /// delete's transaction ([`Self::archives_owed_on_delete`]), made as
    /// the object's owner whoever deletes, and a replica that merges the
    /// delete archives nothing.
    fn archive_object_on_document_delete(&self) -> bool {
        false
    }

    fn archives_owed_on_delete(&self) -> bool {
        true
    }

    async fn stage_hybrid_worker(
        &self,
    ) -> crate::Result<vera_client::administration::CommandKeyChange> {
        self.stage_worker_key(0).await
    }

    async fn hybrid_worker_enrolled(&self) -> crate::Result<bool> {
        let epoch = self.admitted().await?;
        let genesis = *self.genesis_id.get().ok_or_else(|| {
            ProviderError::Config("hybrid signing requires an authenticated Vera genesis".into())
        })?;
        let signer = *nuclei::time::timeout(self.sync_timeout, self.worker.clone().lock_owned())
            .await
            .map_err(|error| ProviderError::Unavailable(error.to_string()))?
            .public_key();
        let unavailable =
            |error: String| ProviderError::Unavailable(format!("Vera worker binding: {error}"));
        let head = self.client.holder_finalized_head(self.deployment).await?;
        let holder = self
            .trust
            .verified(&head)
            .await
            .map_err(|error| unavailable(error.to_string()))?;
        if holder.term != epoch {
            return Err(unavailable(
                "the holder's finalized head is from a different term".into(),
            ));
        }
        edge::compat(
            self.light_client
                .wait_for_height(holder.height, self.sync_timeout),
        )
        .await
        .map_err(|error| unavailable(error.to_string()))?;
        let response = self.read_worker_binding(&signer).await?;
        let revision = self
            .trust
            .finalized_block(&response.revision)
            .map_err(|error| unavailable(error.to_string()))?;
        check_worker_binding_revision(
            (holder.height, holder.term, holder.id()),
            (revision.height, revision.term, revision.id()),
        )?;
        let enrolled = if let Some(record) = response.record.value {
            let binding = CommandKeyRecord::decode(&record)
                .map_err(|error| unavailable(error.to_string()))?;
            let worker = nuclei::time::timeout(self.sync_timeout, self.worker.clone().lock_owned())
                .await
                .map_err(|error| ProviderError::Unavailable(error.to_string()))?;
            worker.verify_first_hybrid_binding(genesis, &binding)?;
            true
        } else {
            false
        };
        self.follower.still(epoch, &ReadScope::Unscoped)?;
        Ok(enrolled)
    }

    async fn stage_hybrid_worker_rotation(
        &self,
        expected_generation: std::num::NonZeroU64,
    ) -> crate::Result<vera_client::administration::CommandKeyChange> {
        self.stage_worker_key(expected_generation.get()).await
    }

    async fn rotate_hybrid_worker(
        &self,
        change: &vera_client::administration::CommandKeyChange,
    ) -> crate::Result<()> {
        let epoch = self.admitted().await?;
        let worker = nuclei::time::timeout(self.sync_timeout, self.worker.clone().lock_owned())
            .await
            .map_err(|error| ProviderError::Unavailable(error.to_string()))?;
        let change_for_keyring = change.clone();
        let next = self
            .edge
            .spawn_blocking(move || worker.verify_staged_rotation(&change_for_keyring))
            .await
            .map_err(|error| ProviderError::Unavailable(error.to_string()))??;
        let response = self.read_worker_binding(&change.signer).await?;
        let record = response
            .record
            .value
            .ok_or_else(|| ProviderError::Config("hybrid worker is not enrolled".into()))?;
        let binding = CommandKeyRecord::decode(&record)
            .map_err(|error| ProviderError::Unavailable(error.to_string()))?;
        self.follower.still(epoch, &ReadScope::Unscoped)?;
        if binding.generation == next && binding.public_key == change.public_key {
            return Ok(());
        }
        if binding.generation != change.expected_generation {
            return Err(ProviderError::Config(
                "hybrid command key rotation is stale".into(),
            ));
        }
        let calldata = vera_client::administration::encode_hybrid_command_key_rotation(change);
        let outcome = self
            .confirm_module_tx(vera_client::VERA_ADDRESS, calldata.into())
            .await?;
        if outcome.receipt.success() {
            Ok(())
        } else {
            Err(submission::rejected(&outcome))
        }
    }

    async fn submit_sealed_bulletin(
        &self,
        command: SealedBulletinCommand<'_>,
    ) -> Result<vera_domain::ExecutionReceipt, SealedBulletinError> {
        Self::submit_sealed_bulletin(self, command).await
    }

    async fn submit_sealed_bulletin_with_revision(
        &self,
        command: super::SealedBulletinCommand<'_>,
    ) -> Result<super::SealedBulletinConfirmation, super::SealedBulletinError> {
        Self::submit_sealed_bulletin_with_revision(self, command).await
    }

    async fn publish_sealed_bulletin_post(
        &self,
        post: &super::SealedPost,
    ) -> Result<String, SealedBulletinError> {
        Self::publish_sealed_bulletin_post(self, post).await
    }

    async fn publish_sealed_bulletin_with_revision(
        &self,
        post: &super::SealedPost,
    ) -> Result<super::SealedBulletinPublication, super::SealedBulletinError> {
        Self::publish_sealed_bulletin_with_revision(self, post).await
    }

    async fn prepare_sealed_bulletin_post(
        &self,
        namespace: &str,
        publisher: &str,
        devices: &[[u8; 32]],
        plaintext: &[u8],
    ) -> Result<super::SealedPost, SealedBulletinError> {
        Self::prepare_sealed_bulletin_post(self, namespace, publisher, devices, plaintext).await
    }

    async fn prepare_sealed_bulletin_at_least(
        &self,
        namespace: &str,
        publisher: &str,
        devices: &[[u8; 32]],
        plaintext: &[u8],
        minimum_revision: u64,
    ) -> Result<super::SealedPost, super::SealedBulletinError> {
        Self::prepare_sealed_bulletin_at_least(
            self,
            namespace,
            publisher,
            devices,
            plaintext,
            minimum_revision,
        )
        .await
    }

    async fn prepare_sealed_bulletin_after(
        &self,
        namespace: &str,
        publisher: &str,
        devices: &[[u8; 32]],
        plaintext: &[u8],
        fence: &super::SealedBulletinFence,
    ) -> Result<super::SealedPost, super::SealedBulletinError> {
        Self::prepare_sealed_bulletin_after(self, namespace, publisher, devices, plaintext, fence)
            .await
    }

    async fn open_sealed_bulletin_after(
        &self,
        namespace: &str,
        post_id: &str,
        device: &[u8; 32],
        key: &super::DeviceEncryptionKey,
        fence: &super::SealedBulletinFence,
    ) -> Result<Option<Vec<u8>>, super::SealedBulletinError> {
        Self::open_sealed_bulletin_after(self, namespace, post_id, device, key, fence).await
    }

    async fn prove_sealed_bulletin_reader(
        &self,
        namespace: &str,
        device: &ed25519_dalek::SigningKey,
        key: &super::DeviceEncryptionKey,
    ) -> Result<super::ReaderPossession, SealedBulletinError> {
        Self::prove_sealed_bulletin_reader(self, namespace, device, key).await
    }

    async fn open_sealed_bulletin_post(
        &self,
        namespace: &str,
        post_id: &str,
        device: &[u8; 32],
        key: &super::DeviceEncryptionKey,
    ) -> Result<Option<Vec<u8>>, SealedBulletinError> {
        Self::open_sealed_bulletin_post(self, namespace, post_id, device, key).await
    }

    async fn open_sealed_bulletin_at_least(
        &self,
        namespace: &str,
        post_id: &str,
        device: &[u8; 32],
        key: &super::DeviceEncryptionKey,
        minimum_revision: u64,
    ) -> Result<Option<Vec<u8>>, super::SealedBulletinError> {
        Self::open_sealed_bulletin_at_least(self, namespace, post_id, device, key, minimum_revision)
            .await
    }

    async fn create_bearer_token(&self, did: &str) -> crate::Result<String> {
        self.create_bearer_token_as(&defra_core::RequestContext::ambient(), did)
            .await
    }

    async fn create_bearer_token_as(
        &self,
        context: &defra_core::RequestContext,
        did: &str,
    ) -> crate::Result<String> {
        if did_spelling::defra(did) == self.actor_did {
            return bearer::create_bearer_token(
                self.signer.as_ref(),
                &did_spelling::wire(&self.actor_did),
                &self.worker_did,
                self.deployment,
                300,
            )
            .await
            .map_err(Into::into);
        }

        if let Some(token) = resolve_registered_or_passthrough_bearer_token_as(
            context,
            did,
            &self.worker_did,
            self.deployment,
        )
        .await?
        {
            return Ok(token);
        }

        tracing::warn!(
            did,
            "vera.rs bearer token creation failed: no signing config for DID and no request token"
        );
        Err(ProviderError::Config(format!(
            "no signing config found for DID: {}",
            did
        )))
    }

    fn self_did(&self) -> Option<String> {
        Some(self.actor_did.clone())
    }

    fn canonical_actor(&self, did: &str) -> String {
        did_spelling::defra(did).into_owned()
    }

    fn holds_key_for(&self, did: &str) -> bool {
        did_spelling::defra(did) == self.actor_did || holds_registered_key(did)
    }

    fn takes_subject_commands(&self) -> bool {
        true
    }

    /// A submission is confirmed by its verified receipt, so a rejected one
    /// was executed and refused.
    fn write_refused(&self, error: &ProviderError) -> bool {
        matches!(error, ProviderError::Transaction(_))
    }

    fn journals_owed_requests(&self) -> bool {
        true
    }

    fn owed_request(&self, calls: &[crate::provider::OwedCall<'_>]) -> crate::Result<Vec<u8>> {
        self.prepare_owed_request(calls)
    }

    async fn owed_request_floor(&self) -> crate::Result<u64> {
        self.owed_floor().await
    }

    async fn journal_owed_request(&self, request: &[u8]) -> crate::Result<String> {
        self.journal_owed(request).await
    }

    async fn owed_request_outcome(
        &self,
        digest: &str,
        tx: Option<&str>,
        floor: Option<u64>,
    ) -> crate::Result<crate::provider::OwedRequestOutcome> {
        self.owed_outcome(digest, tx, floor).await
    }

    async fn create_policy(
        &self,
        policy_yaml: &str,
        nonce: Option<acp::PolicyNonce>,
    ) -> crate::Result<String> {
        self.create_policy_with(policy_yaml, nonce).await
    }

    async fn create_policy_pending(&self, policy_id: &str) -> crate::Result<bool> {
        self.pending_policy_create(policy_id).await
    }

    async fn register_object(
        &self,
        bearer_token: &str,
        policy_id: &str,
        resource: &str,
        object_id: &str,
        relationships: &[acp::DerivedRelationship],
    ) -> crate::Result<()> {
        let command = crate::PolicyCommand {
            policy_id,
            resource,
            object_id,
            action: crate::PolicyAction::register(relationships),
        };
        let send_tx_start = Instant::now();
        self.send_command(bearer_token, &command).await?;
        tracing::info!(
            doc_id = %object_id,
            elapsed = ?send_tx_start.elapsed(),
            "vera.rs register_object send_tx completed"
        );

        Ok(())
    }

    async fn register_objects(
        &self,
        bearer_token: &str,
        objects: &[acp::AcpObject<'_>],
    ) -> crate::Result<()> {
        let calldata = registration_list::calldata(bearer_token, objects)?;
        let send_tx_start = Instant::now();
        self.send_tx(calldata).await?;
        tracing::info!(
            objects = objects.len(),
            elapsed = ?send_tx_start.elapsed(),
            "vera.rs register_objects send_tx completed"
        );
        Ok(())
    }

    async fn register_view_objects(
        &self,
        token: &str,
        objects: &[acp::AcpObject<'_>],
    ) -> crate::Result<Option<acp::VeraRegistrationReceipt>> {
        let calldata = if let [object] = objects {
            let command = policy_cmd::typed(&crate::PolicyCommand {
                policy_id: object.policy_id,
                resource: object.resource,
                object_id: object.object_id,
                action: crate::PolicyAction::register(object.relationships),
            })?;
            policy_cmd::calldata(token, object.policy_id, &command)?
        } else {
            registration_list::calldata(token, objects)?
        };
        let confirmed = self.confirm_fresh_tx(calldata).await?;
        Ok(Some(acp::VeraRegistrationReceipt {
            deployment: self.deployment,
            submission: confirmed.receipt.tx_hash.0,
            revision: confirmed.revision,
            execution_block: Some(confirmed.block_hash.0),
            sequence: confirmed.sequence,
        }))
    }

    fn binds_view_registrations(&self) -> bool {
        true
    }

    fn view_journal_id(&self) -> Option<acp::ViewJournalId> {
        Some(self.view_journal_id)
    }

    async fn register_bound_view_objects(
        &self,
        token: &str,
        objects: &[acp::AcpObject<'_>],
        permit: acp::ViewRegistrationPermit,
    ) -> (crate::Result<()>, Option<acp::ViewRegistrationHandoff>) {
        self.send_bound_registration(token, objects, permit).await
    }

    async fn view_registration_outcome(
        &self,
        id: acp::AppAttemptId,
    ) -> crate::Result<acp::ViewRegistrationLookup> {
        self.bound_registration_outcome(id).await
    }

    async fn acknowledge_view_registration(
        &self,
        handoff: acp::ViewRegistrationHandoff,
    ) -> crate::Result<()> {
        self.acknowledge_bound_registration(handoff).await
    }

    async fn archive_object(
        &self,
        bearer_token: &str,
        policy_id: &str,
        resource: &str,
        object_id: &str,
    ) -> crate::Result<()> {
        let command = policy_cmd::archive_object(resource, object_id);
        self.send_policy_cmd(bearer_token, policy_id, &command)
            .await
    }

    async fn transfer_object(
        &self,
        bearer_token: &str,
        policy_id: &str,
        resource: &str,
        object_id: &str,
        new_owner: &str,
    ) -> crate::Result<()> {
        let command = crate::PolicyCommand {
            policy_id,
            resource,
            object_id,
            action: crate::PolicyAction::TransferObject { new_owner },
        };
        self.send_command(bearer_token, &command).await
    }

    async fn set_relationship(
        &self,
        bearer_token: &str,
        policy_id: &str,
        resource: &str,
        object_id: &str,
        relation: &str,
        subject: &SubjectRef,
    ) -> crate::Result<bool> {
        let command = crate::PolicyCommand {
            policy_id,
            resource,
            object_id,
            action: crate::PolicyAction::SetRelationship {
                relation,
                subject: crate::PolicySubject::Actor(subject),
            },
        };
        self.send_command(bearer_token, &command).await?;
        Ok(true)
    }

    async fn delete_relationship(
        &self,
        bearer_token: &str,
        policy_id: &str,
        resource: &str,
        object_id: &str,
        relation: &str,
        subject: &SubjectRef,
    ) -> crate::Result<bool> {
        let command = crate::PolicyCommand {
            policy_id,
            resource,
            object_id,
            action: crate::PolicyAction::DeleteRelationship {
                relation,
                subject: crate::PolicySubject::Actor(subject),
            },
        };
        self.send_command(bearer_token, &command).await?;
        Ok(true)
    }

    async fn set_relationship_subject(
        &self,
        policy_id: &str,
        resource: &str,
        object_id: &str,
        relation: &str,
        kind: u8,
        subject_resource: &str,
        subject_object_id: &str,
        subject_relation: &str,
    ) -> crate::Result<bool> {
        let token = self.create_bearer_token(&self.actor_did).await?;
        self.set_relationship_subject_as(
            &token,
            policy_id,
            resource,
            object_id,
            relation,
            kind,
            subject_resource,
            subject_object_id,
            subject_relation,
        )
        .await
    }

    async fn delete_relationship_subject(
        &self,
        policy_id: &str,
        resource: &str,
        object_id: &str,
        relation: &str,
        kind: u8,
        subject_resource: &str,
        subject_object_id: &str,
        subject_relation: &str,
    ) -> crate::Result<bool> {
        let token = self.create_bearer_token(&self.actor_did).await?;
        self.delete_relationship_subject_as(
            &token,
            policy_id,
            resource,
            object_id,
            relation,
            kind,
            subject_resource,
            subject_object_id,
            subject_relation,
        )
        .await
    }

    async fn set_relationship_subject_as(
        &self,
        bearer_token: &str,
        policy_id: &str,
        resource: &str,
        object_id: &str,
        relation: &str,
        kind: u8,
        subject_resource: &str,
        subject_object_id: &str,
        subject_relation: &str,
    ) -> crate::Result<bool> {
        let subject = crate::PolicySubject::Structured {
            kind,
            resource: subject_resource,
            object_id: subject_object_id,
            relation: subject_relation,
        };
        let command = crate::PolicyCommand {
            policy_id,
            resource,
            object_id,
            action: crate::PolicyAction::SetRelationship { relation, subject },
        };
        self.send_command(bearer_token, &command).await?;
        Ok(true)
    }

    async fn delete_relationship_subject_as(
        &self,
        bearer_token: &str,
        policy_id: &str,
        resource: &str,
        object_id: &str,
        relation: &str,
        kind: u8,
        subject_resource: &str,
        subject_object_id: &str,
        subject_relation: &str,
    ) -> crate::Result<bool> {
        let subject = crate::PolicySubject::Structured {
            kind,
            resource: subject_resource,
            object_id: subject_object_id,
            relation: subject_relation,
        };
        let command = crate::PolicyCommand {
            policy_id,
            resource,
            object_id,
            action: crate::PolicyAction::DeleteRelationship { relation, subject },
        };
        self.send_command(bearer_token, &command).await?;
        Ok(true)
    }

    async fn query_policy(&self, policy_id: &str) -> crate::Result<Option<ProviderPolicyInfo>> {
        let id = hex::encode(Self::policy_id_to_bytes32(policy_id)?);
        let proof = self
            .admitted_read(ReadScope::Unscoped, || async {
                verified(self.light_client.header_chain(), || {
                    self.light_client.read_policy(&id)
                })
                .await
                .map_err(|e| ProviderError::Query(format!("policy proof: {e}")))
            })
            .await?;
        policy_info(&id, proof.value.as_deref())
    }

    /// [`Self::query_policy`] fetched now rather than answered from a record
    /// verified earlier. A policy another client made on this deployment
    /// changes the state root, but the light client still holds the root
    /// before it until it verifies a newer head, and its cache answers this
    /// policy as absent at that older revision.
    async fn query_policy_current(
        &self,
        policy_id: &str,
    ) -> crate::Result<Option<ProviderPolicyInfo>> {
        let id = hex::encode(Self::policy_id_to_bytes32(policy_id)?);
        let key = acp_light_client::cache::keys::policy_key(&id);
        let value = self
            .admitted_read(ReadScope::Unscoped, || async {
                verified(self.light_client.header_chain(), || async {
                    let minimum = self
                        .light_client
                        .header_chain()
                        .fresh_state()
                        .map_err(|error| {
                            ProviderError::Query(format!("current policy state: {error}"))
                        })?
                        .height;
                    self.light_client
                        .proof_client()
                        .fetch_and_verify_record(acp_light_client::ModuleId::Acp, &key, minimum)
                        .await
                        .map(|response| response.record.value.map(|value| value.to_vec()))
                        .map_err(|error| ProviderError::Query(format!("policy proof: {error}")))
                })
                .await
            })
            .await?;
        policy_info(&id, value.as_deref())
    }

    async fn query_object_owner(
        &self,
        policy_id: &str,
        resource: &str,
        object_id: &str,
    ) -> crate::Result<(bool, String)> {
        let policy = hex::encode(Self::policy_id_to_bytes32(policy_id)?);
        let object = acp_light_client::Object {
            resource: resource.into(),
            id: object_id.into(),
        };
        let owner = self
            .admitted_read(ReadScope::Policy { policy: &policy }, || async {
                verified(self.light_client.header_chain(), || {
                    self.light_client.read_object_owner(&policy, &object)
                })
                .await
                .map_err(|e| reach::read_error(&self.light_client, "owner proof", e))
            })
            .await?;
        Ok(match owner {
            Some(owner) => (true, did_spelling::defra(owner.0.as_str()).into_owned()),
            None => (false, String::new()),
        })
    }

    async fn query_object_registration(
        &self,
        policy_id: &str,
        resource: &str,
        object_id: &str,
    ) -> Result<ObjectRegistration, ProviderError> {
        let policy = hex::encode(Self::policy_id_to_bytes32(policy_id)?);
        let object = acp_light_client::Object {
            resource: resource.into(),
            id: object_id.into(),
        };
        self.admitted_read(ReadScope::Policy { policy: &policy }, || async {
            verified(self.light_client.header_chain(), || async {
                let minimum = self
                    .light_client
                    .header_chain()
                    .fresh_state()
                    .map_err(|error| {
                        ProviderError::Query(format!("fresh object registration state: {error}"))
                    })?
                    .height;
                let (revision, registration) = self
                    .light_client
                    .proof_client()
                    .read_current_object_registration(&policy, &object, minimum)
                    .await
                    .map_err(|error| {
                        reach::read_error(&self.light_client, "object registration proof", error)
                    })?;

                let registration = match registration {
                    LightObjectRegistration::Live(owner) => {
                        ObjectRegistration::Live(did_spelling::defra(owner.0.as_str()).into_owned())
                    }
                    LightObjectRegistration::Archived => ObjectRegistration::Archived,
                    LightObjectRegistration::Absent => {
                        let policy_record =
                            self.light_client
                                .read_policy(&policy)
                                .await
                                .map_err(|error| {
                                    reach::read_error(
                                        &self.light_client,
                                        "policy liveness proof",
                                        error,
                                    )
                                })?;
                        if policy_record.module_state_root != revision.module_state_root {
                            return Err(ProviderError::ProofsOvertaken("policy liveness"));
                        }
                        if policy_record.value.is_some() {
                            ObjectRegistration::Absent
                        } else {
                            ObjectRegistration::RetiredPolicy
                        }
                    }
                };

                Ok(registration)
            })
            .await
        })
        .await
    }

    async fn read_certified_assignments(
        &self,
        query: AssignmentQuery<'_>,
    ) -> crate::Result<CertifiedAssignments> {
        self.admitted_read(
            ReadScope::Policy {
                policy: query.policy,
            },
            || assignments::read(self, query),
        )
        .await
    }

    async fn query_actor_relationship(
        &self,
        query: ActorRelationshipQuery<'_>,
    ) -> crate::Result<bool> {
        // An observation overtaken by a block between its reads is asked
        // again from the policy read, as every overtaken read is.
        self.admitted_read(
            ReadScope::Policy {
                policy: query.policy,
            },
            || async {
                verified(self.light_client.header_chain(), || {
                    exact_relationship::query(&self.light_client, query)
                })
                .await
                .map_err(|error| match error {
                    ProofReadError::Provider(error) => error,
                    other => reach::read_error(&self.light_client, "exact relationship", other),
                })
            },
        )
        .await
    }

    async fn verify_transport_sentinel(
        &self,
        query: &acp::TransportSentinelQuery,
    ) -> crate::Result<bool> {
        self.admitted_read(
            ReadScope::Policy {
                policy: &query.policy,
            },
            || async {
                verified(self.light_client.header_chain(), || {
                    exact_relationship::sentinel(&self.light_client, query)
                })
                .await
                .map_err(|error| match error {
                    ProofReadError::Provider(error) => error,
                    other => reach::read_error(&self.light_client, "transport sentinel", other),
                })
            },
        )
        .await
    }

    async fn replica_group_member(
        &self,
        group: &acp::ReplicaGroup,
        signer: &identity::Did,
    ) -> crate::Result<bool> {
        self.admitted_read(
            ReadScope::Policy {
                policy: &group.policy,
            },
            || assignments::group_member(self, group, signer),
        )
        .await
    }

    async fn verify_access(
        &self,
        policy_id: &str,
        resource: &str,
        object_id: &str,
        permission: &str,
        actor_did: &str,
    ) -> crate::Result<bool> {
        let request = access_request(resource, object_id, permission, actor_did)?;
        self.admitted_read(ReadScope::Policy { policy: policy_id }, || async {
            verified(self.light_client.header_chain(), || {
                self.light_client.verify_access(policy_id, &request)
            })
            .await
            .map_err(|e| reach::read_error(&self.light_client, "verified permission", e))
        })
        .await
    }

    async fn create_access_decision(
        &self,
        policy_id: &str,
        resource: &str,
        object_id: &str,
        permission: &str,
        actor_did: &str,
    ) -> crate::Result<Option<String>> {
        let request = access_request(resource, object_id, permission, actor_did)?;
        let call = IAcp::checkAccessCall {
            policyId: Self::policy_id_to_bytes32(policy_id)?,
            resources: vec![resource.to_string()],
            objectIds: vec![object_id.to_string()],
            permissions: vec![permission.to_string()],
            actor: did_spelling::wire(actor_did).into_owned(),
        };
        let confirmed = self
            .send_tx_with_sequence(Bytes::from(call.abi_encode()))
            .await?;
        let expected = acp_light_client::DecisionRequest {
            deployment_id: self.deployment,
            policy_id: policy_id.into(),
            creator: self.worker_did.clone(),
            creator_sequence: confirmed.sequence,
            request,
        };
        let decision = self
            .admitted_read(ReadScope::Policy { policy: policy_id }, || async {
                verified(self.light_client.header_chain(), || {
                    self.light_client.verify_access_decision(&expected)
                })
                .await
                .map_err(|e| ProviderError::Query(format!("verified access decision: {e}")))
            })
            .await?;
        Ok(Some(decision.id))
    }

    /// Every decision is a permission proof the light client verifies at a
    /// revision younger than the configured trust period.
    fn proves_decisions(&self) -> bool {
        true
    }

    /// The state decisions are remembered under, while it is fresh. Once the
    /// light client's newest state is older than its freshness limit there
    /// is none, so no decision made at it is given again: the check goes to
    /// the light client, which refuses a stale state. The state names the
    /// last term checked, so nothing remembered before a switch of the
    /// deployment's active device is given after it. There is none while a
    /// switch is unchecked, nor while its check waits on a backup: each
    /// decision then goes to `verify_access`, which refuses one a waiting
    /// request could change.
    fn decision_state(&self) -> Option<String> {
        if self.follower.waits() {
            return None;
        }
        self.follower.admit_read(&ReadScope::Unscoped).ok()?;
        self.light_client
            .header_chain()
            .fresh_state()
            .ok()
            .map(|state| {
                format!(
                    "{}:{}",
                    self.follower.epoch(),
                    format_root(state.module_state_root)
                )
            })
    }

    fn acp_light_client_status(&self) -> crate::Result<AcpLightClientStatus> {
        let sync = self.light_client.header_chain().state();
        let last_invalidation_height = self.light_client_observability.load(Ordering::Relaxed);

        Ok(AcpLightClientStatus {
            height: sync.as_ref().map_or(0, |state| state.height),
            chain_time: sync.as_ref().map(|state| state.timestamp),
            module_state_root: sync
                .as_ref()
                .map_or_else(String::new, |state| format_root(state.module_state_root)),
            cache_entries: self.light_client.cache().len(),
            owner_cache_entries: 0,
            owner_cache_bytes: 0,
            owner_cache_hits: 0,
            owner_cache_misses: 0,
            last_invalidation_height,
            connected: sync.is_some(),
            owed_replays: self.follower.follow.owed_replays(),
        })
    }

    /// One outbox per provider. A provider several nodes share cannot tell
    /// whose outbox a voided change belongs in, nor make another node's
    /// owed revocation deny: a term that leaves changes to owe again then
    /// fails closed.
    fn owe_voided_to(&self, sink: std::sync::Weak<dyn acp::OweAgain>) {
        if self.follower.sink.set(sink).is_err() {
            self.follower
                .shared
                .store(true, std::sync::atomic::Ordering::Release);
            tracing::warn!(
                "this vera.rs provider serves several nodes: a switch of its deployment's \
                 active device that voids a change it confirmed fails closed"
            );
        }
    }

    fn set_recovery_source(&self, source: std::sync::Weak<dyn acp::RecoverySource>) {
        if self.follower.recovery.set(source).is_err() {
            tracing::warn!("this vera.rs provider already has a recovery source");
        }
    }

    fn delegation_audience(&self) -> Option<acp::DelegationAudience> {
        Some(acp::DelegationAudience {
            worker: self.worker_did.clone(),
            deployment: self.deployment,
            genesis_id: self.genesis_id.get().copied(),
        })
    }

    fn caller_of_delegation(&self, token: &str) -> Option<crate::Result<identity::auth::Caller>> {
        bearer::is_delegation(token).then(|| {
            bearer::caller_of_delegation(token, &self.worker_did, self.deployment)
                .map_err(|error| refused("caller delegation", error))
        })
    }

    fn caller_of_request_delegation(
        &self,
        token: &str,
        command: &crate::PolicyCommand<'_>,
    ) -> Option<crate::Result<String>> {
        let audience = self.delegation_audience()?;
        bearer::caller_of_request_delegation(token, &audience, || request_digest(command))
            .map(|caller| caller.map_err(|error| refused("request delegation", error)))
    }
}

impl VeraRsProvider {
    /// Whether `term` is still the certified one. A pass asks before and
    /// after each proof it reads, so a page holds only what its term showed.
    fn still_recovering(&self, term: u64) -> acp::Result<()> {
        if self.follower.certified() == term {
            return Ok(());
        }
        Err(acp::Error::RecoveryObservation(format!(
            "Vera recovery term changed from {term}"
        )))
    }
}

#[async_trait]
impl acp::RecoveryVerifier for VeraRsProvider {
    async fn term(&self) -> acp::Result<u64> {
        Ok(self.follower.certified())
    }

    async fn object_owner(
        &self,
        term: u64,
        policy_id: &str,
        resource: &str,
        object_id: &str,
    ) -> acp::Result<Option<String>> {
        self.still_recovering(term)?;
        let policy = Self::policy_id_to_bytes32(policy_id)
            .map_err(|error| acp::Error::RecoveryObservation(error.to_string()))
            .map(hex::encode)?;
        let object = acp_light_client::Object {
            resource: resource.into(),
            id: object_id.into(),
        };
        let owner = verified(self.light_client.header_chain(), || {
            self.light_client.read_object_owner(&policy, &object)
        })
        .await
        .map_err(|error| {
            acp::Error::RecoveryObservation(
                reach::read_error(&self.light_client, "recovery owner proof", error).to_string(),
            )
        })?;
        self.still_recovering(term)?;
        Ok(owner.map(|owner| did_spelling::defra(owner.0.as_str()).into_owned()))
    }

    async fn relationship(
        &self,
        term: u64,
        owner: &identity::Did,
        policy_id: &str,
        resource: &str,
        object_id: &str,
        relation: &str,
        subject: &acp::OwedSubject,
    ) -> acp::Result<acp::Observed> {
        self.still_recovering(term)?;
        // The deployment is asked about one explicit actor, as every other
        // observation is; any other subject cannot be read.
        let actor = match acp::Subject::from(subject.clone()) {
            acp::Subject::Entity(did) if !did.is_wildcard() => did.as_str().to_owned(),
            other => {
                return Ok(acp::Observed::Unobservable(format!(
                    "a recovery pass cannot read the subject {other:?}"
                )));
            }
        };
        // The deployment shows a relationship to the object's owner and to
        // the relation's managers. The pass reads the node's own record of
        // the object, whose owner the deployment was just seen to hold.
        let query = ActorRelationshipQuery {
            requester: owner.as_str(),
            actor: &actor,
            policy: policy_id,
            resource,
            object: object_id,
            relation,
        };
        let observed = verified(self.light_client.header_chain(), || {
            exact_relationship::query(&self.light_client, query)
        })
        .await;
        self.still_recovering(term)?;
        match observed {
            Ok(true) => Ok(acp::Observed::Held),
            Ok(false) => Ok(acp::Observed::Absent),
            Err(ProofReadError::Provider(error @ ProviderError::RelationshipObservationDenied)) => {
                Ok(acp::Observed::Unobservable(error.to_string()))
            }
            Err(ProofReadError::Provider(error)) => {
                Err(acp::Error::RecoveryObservation(error.to_string()))
            }
            Err(error) => Err(acp::Error::RecoveryObservation(
                reach::read_error(&self.light_client, "recovery relationship proof", error)
                    .to_string(),
            )),
        }
    }
}

/// A delegation refused as `what`: one that does not hold at the node's
/// time keeps its window, so its signer can issue it again at that time.
fn refused(what: &'static str, error: bearer::CallerDelegationError) -> ProviderError {
    match error {
        bearer::CallerDelegationError::Window(window) => {
            ProviderError::DelegationOutsideWindow(window)
        }
        source => ProviderError::Delegation {
            operation: what,
            source,
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crypto::PrivateKey;
    use identity::Identity;
    use vera_client::Secp256k1SigningKey as SigningKey;

    #[test]
    fn staged_worker_requires_a_binding_proof_at_the_certified_holder_advance() {
        let holder = (56, 2, BlockId(B256::repeat_byte(1)));
        let other = BlockId(B256::repeat_byte(2));
        for record in [
            (55, 2, other),
            (56, 2, other),
            (57, 1, other),
            (57, 3, other),
        ] {
            assert!(matches!(
                check_worker_binding_revision(holder, record),
                Err(ProviderError::Unavailable(_))
            ));
        }
        check_worker_binding_revision(holder, holder).unwrap();
        check_worker_binding_revision(holder, (57, 2, other)).unwrap();
    }

    #[nuclei::test]
    async fn trusted_consensus_key_is_required_before_connecting() {
        let root = tempfile::tempdir().unwrap();
        let keys = keyring::FileKeyring::open(root.path().join("keys"), b"test").unwrap();
        for (index, key) in ["", "not-hex", "00"].into_iter().enumerate() {
            let worker =
                NativeWorker::open(&root.path().join(index.to_string()), &keys, 9001).unwrap();
            let error = VeraRsProvider::new(
                "http://127.0.0.1:1".into(),
                key,
                GenesisSource::Unnamed,
                &[],
                worker,
                &AcpTuning::default(),
                None,
                &edge::testing::edge(),
            )
            .await
            .err()
            .expect("invalid key must reject configuration");
            assert!(
                matches!(error, ProviderError::Config(ref message) if message.contains("trusted consensus key"))
            );
        }
    }

    fn store_remote_secp256r1_identity(did: &str) {
        let private_key = crypto::generate_secp256r1().expect("should generate secp256r1 key");
        let public_key = private_key.public_key();
        let public_key_bytes = public_key.raw_owned();
        let public_key_hex = hex::encode(&public_key_bytes);
        defra_core::signing::store_identity(
            did,
            defra_core::signing::SigningConfig {
                key_type: defra_core::signing::SigningKeyType::Secp256r1,
                private_key_bytes: Vec::new(),
                public_key_bytes,
                public_key_hex,
                remote_signer: None,
                signing_authorization: None,
            },
        )
        .expect("the store takes the identity");
    }

    #[nuclei::test]
    async fn resolve_registered_or_passthrough_bearer_token_uses_request_token_for_remote_identity()
    {
        let did = "did:key:zRemoteVeraRsToken";
        let token = "device.jwt.token".to_string();
        store_remote_secp256r1_identity(did);
        let request = defra_core::RequestContext::default()
            .with_bearer(Some(did.to_string()), Some(token.clone()));

        let resolved = resolve_registered_or_passthrough_bearer_token_as(
            &request,
            did,
            "did:key:submitter",
            9001,
        )
        .await
        .expect("resolution should succeed")
        .expect("token should resolve");
        assert_eq!(resolved, token);
    }

    #[nuclei::test]
    async fn a_request_token_under_either_issuer_spelling_is_passed_through() {
        use base64::Engine;
        let key = SigningKey::from_slice(&[42; 32]).expect("valid key");
        let did = bearer::did_from_signing_key(&key, false);
        let token = |issuer: &str| {
            let payload = base64::engine::general_purpose::URL_SAFE_NO_PAD
                .encode(serde_json::json!({ "iss": issuer }).to_string());
            format!("header.{payload}.signature")
        };
        store_remote_secp256r1_identity(&did);

        for compressed in [true, false] {
            let carried = token(&bearer::did_from_signing_key(&key, compressed));
            let request = defra_core::RequestContext::default()
                .with_bearer(Some(did.clone()), Some(carried.clone()));
            let passed = resolve_registered_or_passthrough_bearer_token_as(
                &request,
                &did,
                "did:key:w",
                9001,
            )
            .await
            .expect("resolution should succeed");
            assert_eq!(passed, Some(carried));
        }
    }

    #[nuclei::test]
    async fn resolve_registered_or_passthrough_bearer_token_builds_local_secp256k1_token() {
        let private_key = crypto::generate_secp256k1().expect("should generate secp256k1 key");
        let raw_identity =
            identity::RawIdentity::from_secp256k1(private_key).expect("identity should build");
        let did = raw_identity.did().expect("did should derive").to_string();

        defra_core::signing::store_identity(
            &did,
            defra_core::signing::SigningConfig {
                key_type: defra_core::signing::SigningKeyType::Secp256k1,
                private_key_bytes: defra_core::signing::SigningConfig::private_key_bytes_from_vec(
                    raw_identity.private_key_bytes().to_vec(),
                ),
                public_key_bytes: raw_identity.public_key_bytes().to_vec(),
                public_key_hex: hex::encode(raw_identity.public_key_bytes()),
                remote_signer: None,
                signing_authorization: None,
            },
        )
        .expect("the store takes the identity");

        let resolved =
            resolve_registered_or_passthrough_bearer_token(&did, "did:key:submitter", 9001)
                .await
                .expect("resolution should succeed")
                .expect("token should resolve");
        use base64::Engine;
        let payload = resolved.split('.').nth(1).expect("token payload");
        let payload = base64::engine::general_purpose::URL_SAFE_NO_PAD
            .decode(payload)
            .expect("payload base64");
        let claims: serde_json::Value = serde_json::from_slice(&payload).expect("claims");
        assert_eq!(claims["iss"], did);
        assert_eq!(claims["sub"], "did:key:submitter");
        assert_eq!(claims["aud"], "vera:9001");
        assert_eq!(claims["scope"], "acp:policy");

        defra_core::signing::clear_request_bearer_token(&did);
    }

    #[test]
    fn root_bound_cache_survives_empty_blocks_and_invalidates_on_root_or_height_regression() {
        let cache = acp_light_client::AcpCache::new(ROOT_BOUND_CACHE_STALENESS);
        let root_a = B256::repeat_byte(0xaa);
        let root_b = B256::repeat_byte(0xbb);
        let value = Arc::<[u8]>::from(&b"policy-record"[..]);

        cache.insert("0xpolicy", Some(value.clone()), 100, root_a);

        // Unchanged module_state_root across thousands of empty blocks stays hot.
        let hit = cache
            .get("0xpolicy", 10_100, root_a)
            .expect("identical root across empty blocks must hit");
        assert_eq!(hit.value.as_deref(), Some(value.as_ref()));
        assert_eq!(hit.module_state_root, root_a);

        // Any module_state_root change is an immediate miss.
        assert!(cache.get("0xpolicy", 101, root_b).is_none());

        // Height regression (e.g. after a term switch) is still rejected.
        assert!(cache.get("0xpolicy", 99, root_a).is_none());
    }
}
