//! Destination-local staging for a shared deployment's finality key.

use std::fmt::Display;
use std::sync::Arc;

use alloy_primitives::{Address, B256};
use commonware_codec::{Copying, DecodeExt as _};
use vera::vera_rs::{
    voter_enrollment_context, AcpLightClient, FreshnessPolicy, HybridRpcEndpoint,
    Mldsa65FinalityConfig, VeraRsClient,
};
use vera_domain::{FinalityTrust as _, PublicKey};
use vera_node::{EmbeddedNode, StagedVoterKey};

use super::{HostError, HostedNode};

fn unavailable(error: impl Display) -> HostError {
    HostError::VoterStaging(error.to_string())
}

/// Stable registry identity and current certified operator sequence for a backup's enrollment.
#[derive(Debug)]
pub struct ValidatorEnrollmentContext {
    pub genesis: B256,
    pub address: Address,
    pub identity: PublicKey,
    pub admission: u64,
    pub sequence: u64,
}

impl HostedNode {
    /// Stage a voter seed on this running backup using only certified reads.
    pub async fn stage_voter_key(
        &self,
        holder_url: &str,
        finality: Option<&Mldsa65FinalityConfig>,
        tuning: &vera::AcpTuning,
        key_id: Option<[u8; 32]>,
    ) -> crate::Result<StagedVoterKey> {
        let slot = self.held.read().await;
        let node = slot.node.as_ref().ok_or(HostError::NotRunning)?;
        if !slot.device.is_backup() {
            return Err(unavailable("the destination must be an embedded backup").into());
        }
        let context = self
            .validator_enrollment_at(node, holder_url, finality, tuning)
            .await?;
        let directory = self.config.data_dir.clone();
        let staged = self
            .edge
            .spawn_blocking(move || {
                vera_node::stage_voter_key(
                    &directory,
                    context.genesis,
                    &context.identity,
                    context.admission,
                    context.sequence,
                    key_id.map(B256::from),
                )
            })
            .await
            .map_err(HostError::Runtime)?
            .map_err(unavailable)?;
        Ok(staged)
    }

    /// Read the certified admission from a backup caught up with its holder.
    pub async fn validator_enrollment_context(
        &self,
        holder_url: &str,
        finality: Option<&Mldsa65FinalityConfig>,
        tuning: &vera::AcpTuning,
    ) -> crate::Result<ValidatorEnrollmentContext> {
        let slot = self.held.read().await;
        let node = slot.node.as_ref().ok_or(HostError::NotRunning)?;
        if !slot.device.is_backup() {
            return Err(unavailable("the destination must be an embedded backup").into());
        }
        if node
            .accepted_term_change()
            .is_some_and(|change| change.holder.as_slice() == node.identity().as_ref())
        {
            return Err(unavailable("the destination is the certified active holder").into());
        }
        self.validator_enrollment_at(node, holder_url, finality, tuning)
            .await
    }

    async fn validator_enrollment_at(
        &self,
        node: &EmbeddedNode,
        holder_url: &str,
        finality: Option<&Mldsa65FinalityConfig>,
        tuning: &vera::AcpTuning,
    ) -> crate::Result<ValidatorEnrollmentContext> {
        let members = node.genesis().registry_members().map_err(unavailable)?;
        let [(address, identity, _)] = members.as_slice() else {
            return Err(unavailable(
                "the embedded deployment must have one stable validator identity",
            )
            .into());
        };
        let public = PublicKey::decode(Copying(identity.as_slice())).map_err(unavailable)?;
        if vera_node::validator_address(&public) != *address {
            return Err(unavailable(
                "the validator identity differs from its genesis registry address",
            )
            .into());
        }

        let genesis = node.genesis_id();
        let endpoint = HybridRpcEndpoint::new(holder_url, genesis).map_err(unavailable)?;
        node.restore_hybrid_rpc(endpoint.clone())
            .await
            .map_err(unavailable)?;
        let holder = VeraRsClient::with_transport(
            VeraRsClient::hybrid_http_transport(
                endpoint.clone(),
                tuning.request_timeout,
                &self.edge,
            )
            .map_err(unavailable)?,
        );
        let transport = Arc::new(self.transport(tuning.request_timeout));
        let light = if let Some(finality) = finality {
            let archive = Arc::new(
                vera_client::VeraClient::new(holder_url)
                    .with_hybrid_endpoint(endpoint)
                    .map_err(unavailable)?,
            );
            let trust = finality
                .restore_live_verifier(
                    archive,
                    self.consensus_key(),
                    genesis.0,
                    tuning.receipt_timeout,
                )
                .await
                .map_err(unavailable)?;
            edge::compat(async {
                AcpLightClient::with_live_finality(transport, trust, 0, FreshnessPolicy::default())
            })
            .await
            .map_err(unavailable)?
        } else {
            edge::compat(async {
                AcpLightClient::for_deployment(
                    transport,
                    self.consensus_key(),
                    genesis,
                    0,
                    FreshnessPolicy::default(),
                )
            })
            .await
            .map_err(unavailable)?
        };
        let head = holder
            .holder_finalized_head(self.chain_id())
            .await
            .map_err(unavailable)?;
        // Local header sync can recover a successor directory while it verifies
        // this height. The advertised height is only a bounded wait until both
        // the holder block and the local term have been authenticated.
        let synced = edge::compat(light.wait_for_height(head.height, tuning.receipt_timeout))
            .await
            .map_err(unavailable)?;
        let holder = light
            .proof_client()
            .finalized_block(&head)
            .map_err(unavailable)?;
        let term = node.term();
        if holder.term != term {
            return Err(unavailable("the active holder is in a different term").into());
        }
        if synced.term != term
            || (synced.height == holder.height && synced.block_hash != holder.id().0)
        {
            return Err(
                unavailable("the verified backup has not reached the active holder").into(),
            );
        }

        let (admission, sequence) =
            voter_enrollment_context(&light, *address, *identity, term, holder.height)
                .await
                .map_err(unavailable)?;
        if node.term() != term {
            return Err(
                unavailable("the active term changed during the enrollment read; retry").into(),
            );
        }
        Ok(ValidatorEnrollmentContext {
            genesis,
            address: *address,
            identity: public,
            admission,
            sequence,
        })
    }
}
