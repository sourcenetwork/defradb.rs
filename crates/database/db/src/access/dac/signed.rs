//! A policy revision its owner signed elsewhere, submitted to the node: a
//! genesis or a later revision. The node checks it as a peer checks one it
//! receives (`revision::judge`) and stores it, so the same signed record is
//! the same revision of the same policy on every node.

use std::sync::Arc;

use acp::nac::NodePermission;
use defra_core::RequestContext;
use storage::corekv::Store;

use super::error::DacPolicyError;
use super::revision::judge::{decode_revision, judge_revision, signed_by_owner, Judged};
use super::revision::policy_id;
use crate::database::DB;

impl<S> DB<S>
where
    S: Store + 'static,
{
    /// Take `record`, a policy revision encoded as a node stores it and
    /// signed by the owner it names, and store it; the revision as stored.
    /// A record the node holds already is answered as it is held.
    pub async fn add_signed_dac_policy_as(
        self: &Arc<Self>,
        context: &RequestContext,
        record: &[u8],
    ) -> crate::Result<acp::PolicyRevisionInfo> {
        self.check_node_access_as(context, NodePermission::DacPolicyAdd)
            .await?;
        self.dac_policies().ok_or(DacPolicyError::AcpNotAvailable)?;
        let (revision, cid) =
            decode_revision(record).map_err(|(_, reason)| DacPolicyError::SignedRefused(reason))?;
        signed_by_owner(&cid, &revision).map_err(DacPolicyError::SignedRefused)?;
        let body = &revision.body;
        let policy = match (&body.policy, &body.nonce) {
            (Some(policy), _) => policy.clone(),
            (None, Some(nonce)) => policy_id(&cid, nonce),
            (None, None) => {
                return Err(DacPolicyError::SignedRefused(format!(
                    "policy revision {cid} is refused: it is neither a genesis nor a revision following one"
                ))
                .into())
            }
        };
        let chain = self.policy_chain(&policy).await?;
        let held = chain
            .as_ref()
            .is_some_and(|chain| chain.revisions.contains_key(&cid));
        if !held {
            if let Some(follows) = body.follows {
                let chain = chain
                    .as_ref()
                    .ok_or_else(|| DacPolicyError::PolicyNotHeld(policy.clone()))?;
                if !chain.revisions.contains_key(&follows) {
                    return Err(DacPolicyError::RevisionNotHeld {
                        policy_id: policy,
                        revision: follows.to_string(),
                    }
                    .into());
                }
                if chain.chain.void().contains(&follows) {
                    return Err(DacPolicyError::FollowsVoid {
                        policy_id: policy,
                        revision: follows.to_string(),
                    }
                    .into());
                }
            }
            match judge_revision(&policy, &cid, &revision, chain.as_ref()) {
                Judged::Refused(reason) => return Err(DacPolicyError::SignedRefused(reason).into()),
                Judged::Waits => return Err(DacPolicyError::PolicyNotHeld(policy).into()),
                Judged::Taken => {}
            }
            let bytes = record.to_vec();
            match body.follows {
                None => {
                    self.store_genesis(&policy, cid, bytes, &body.definition)
                        .await?
                }
                Some(_) => self.store_revision(&policy, cid, bytes).await?,
            }
        }
        let chain = self
            .policy_chain(&policy)
            .await?
            .ok_or_else(|| DacPolicyError::PolicyNotHeld(policy.clone()))?;
        Ok(chain
            .info()
            .into_iter()
            .find(|info| info.cid == cid.to_string())
            .ok_or(DacPolicyError::PolicyNotHeld(policy))?)
    }
}
