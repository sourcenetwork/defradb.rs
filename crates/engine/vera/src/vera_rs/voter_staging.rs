//! Certified context for destination-local voter staging.

use acp_light_client::{AcpLightClient, ModuleId};
use alloy_primitives::Address;
use borsh::BorshDeserialize as _;
use vera_domain::FinalityTrust as _;
use vera_modules::validator_registry::{member_key, MemberRecord};
use vera_modules::vera::administration::{AdministrationState, STATE_KEY};

use crate::ProviderError;

fn unavailable(error: impl std::fmt::Display) -> ProviderError {
    ProviderError::Unavailable(format!("Vera validator enrollment context: {error}"))
}

/// Read the validator admission and operator sequence from the same certified active root.
pub async fn voter_enrollment_context(
    light: &AcpLightClient,
    address: Address,
    identity: [u8; 32],
    term: u64,
    minimum: u64,
) -> crate::Result<(u64, u64)> {
    let key = member_key(address);
    let (member, administration) = edge::compat(async {
        futures::try_join!(
            light.read_current_record(ModuleId::Vera, &key),
            light.read_current_record(ModuleId::Vera, STATE_KEY)
        )
    })
    .await
    .map_err(unavailable)?;
    let state = light.header_chain().fresh_state().map_err(unavailable)?;
    if state.term != term {
        return Err(unavailable(
            "the active term changed during the enrollment read; retry",
        ));
    }
    for revision in [&member.revision, &administration.revision] {
        let block = light
            .proof_client()
            .finalized_block(revision)
            .map_err(unavailable)?;
        if block.term != term
            || block.height < minimum
            || block.module_state_root != state.module_state_root
        {
            return Err(unavailable(
                "the verified registry and operator policy differ in revision; retry",
            ));
        }
    }

    let member = member
        .record
        .value
        .as_deref()
        .and_then(|bytes| MemberRecord::try_from_slice(bytes).ok())
        .filter(|member| member.active && member.consensus_key == identity)
        .ok_or_else(|| {
            unavailable("the local validator identity has no active certified admission")
        })?;
    let administration = administration
        .record
        .value
        .as_deref()
        .and_then(|bytes| AdministrationState::try_from_slice(bytes).ok())
        .ok_or_else(|| unavailable("the deployment has no certified operator sequence"))?;
    Ok((member.admission, administration.sequence))
}
