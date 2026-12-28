//! DAC policies: adding one (Go's `AddDACPolicy`), reading them, and checking
//! a collection's policy against them; and the document actor relationships
//! those policies define. One entry point per operation, which every edge
//! calls.

mod client;
mod error;
mod policies;
mod publish;
pub mod revision;
mod signed;

use std::sync::Arc;

use acp::nac::NodePermission;
use acp::policy_text::{self, PolicyRefusal};
use acp::DacPolicy;
use defra_core::RequestContext;
use storage::corekv::Store;

use crate::database::DB;

pub use client::{DocAcpError, DocRelationship, DocumentRelationships, RelationshipChange};
pub use error::{DacPolicyCause, DacPolicyError};
pub use policies::DacPolicies;

/// What a caller's policy ID is made from, beyond the definition.
#[derive(Clone, Copy)]
enum IdSeed {
    /// The store's next counter.
    Next,
    /// A counter the caller names.
    Counter(u64),
}

impl<S> DB<S>
where
    S: Store,
{
    /// The policy `policy_id` as committed now; `None` when the node holds
    /// none or runs without document ACP.
    pub async fn dac_policy(&self, policy_id: &str) -> crate::Result<Option<Arc<DacPolicy>>> {
        let Some(policies) = self.dac_policies.get() else {
            return Ok(None);
        };
        let txn = self.new_txn(true).await?;
        let view = acp::zanzibar::store::TransactionZanzibarStore::new_unvalidated(txn.acpstore()?);
        Ok(policies.get_in(&view, policy_id).await?)
    }

    /// Every policy the node holds, as committed now.
    pub async fn dac_policy_list(&self) -> crate::Result<Vec<Arc<DacPolicy>>> {
        let policies = self
            .dac_policies
            .get()
            .ok_or(DacPolicyError::AcpNotAvailable)?;
        let txn = self.new_txn(true).await?;
        let view = acp::zanzibar::store::TransactionZanzibarStore::new_unvalidated(txn.acpstore()?);
        Ok(policies.list_in(&view).await?)
    }
}

impl<S> DB<S>
where
    S: Store + 'static,
{
    /// Install the node's DAC policies. First call wins; install them where
    /// the document ACP is installed.
    pub fn set_dac_policies(&self, policies: Arc<DacPolicies>) {
        let _ = self.dac_policies.set(policies);
    }

    /// Run this node without document ACP on purpose: a collection added
    /// under a policy is refused, naming `--document-acp-type`, rather than
    /// added without its policy.
    pub fn refuse_policy_collections(&self) {
        let _ = self.refuses_policies.set(());
    }

    /// The node's DAC policies; `None` when it runs without document ACP.
    pub fn dac_policies(&self) -> Option<&Arc<DacPolicies>> {
        self.dac_policies.get()
    }

    /// Add the YAML `policy` as the identity acting in `context`, its
    /// creator, and return its ID. Go's `AddDACPolicy`.
    pub async fn add_dac_policy_as(
        self: &Arc<Self>,
        context: &RequestContext,
        policy: &str,
    ) -> crate::Result<String> {
        Ok(self.add_policy(context, policy, IdSeed::Next).await?)
    }

    /// [`Self::add_dac_policy_as`] with the local policy ID built from
    /// `counter`, so nodes with different histories derive the same ID for
    /// the same policy.
    pub async fn add_dac_policy_with_counter_as(
        self: &Arc<Self>,
        context: &RequestContext,
        policy: &str,
        counter: u64,
    ) -> crate::Result<String> {
        Ok(self
            .add_policy(context, policy, IdSeed::Counter(counter))
            .await?)
    }

    /// Checked in Go's order: node access, an ACP, a creator, a policy;
    /// then published as the genesis revision, with the counter from `seed`
    /// as its nonce. The ID is derived from the signed genesis and the nonce.
    async fn add_policy(
        self: &Arc<Self>,
        context: &RequestContext,
        policy: &str,
        seed: IdSeed,
    ) -> Result<String, DacPolicyError> {
        self.check_node_access_as(context, NodePermission::DacPolicyAdd)
            .await?;
        let policies = self.dac_policies().ok_or(DacPolicyError::AcpNotAvailable)?;
        let creator = context
            .identity()
            .filter(|creator| !creator.is_empty())
            .ok_or(DacPolicyError::CreatorEmpty)?;
        if policy.is_empty() {
            return Err(DacPolicyError::DataEmpty);
        }
        let failed = |message: String| DacPolicyError::AddFailed {
            source: message.into(),
            acp: policies.kind(),
            creator: creator.to_owned(),
        };
        policy_text::checked(policy).map_err(|e| failed(e.to_string()))?;

        let counter = match seed {
            IdSeed::Counter(counter) => counter,
            IdSeed::Next => policies
                .store()
                .next_policy_counter()
                .await
                .map_err(|e| failed(e.to_string()))?,
        };
        self.publish_genesis(context, policy, &counter.to_string())
            .await
    }

    /// Publish `policy` as a revision of `policy_id` following the revision
    /// `follows`, or the current one, signed by the policy's owner. Checked as
    /// a policy is when added, and against every revision it follows.
    pub async fn publish_dac_policy_revision_as(
        self: &Arc<Self>,
        context: &RequestContext,
        policy_id: &str,
        follows: Option<&str>,
        policy: &str,
    ) -> crate::Result<acp::PolicyRevisionInfo> {
        self.check_node_access_as(context, NodePermission::DacPolicyAdd)
            .await?;
        self.dac_policies().ok_or(DacPolicyError::AcpNotAvailable)?;
        if policy.is_empty() {
            return Err(DacPolicyError::DataEmpty.into());
        }
        let parsed = parse(policy).map_err(|reason| DacPolicyError::RevisionRefused {
            policy_id: policy_id.to_owned(),
            reason,
        })?;
        let cid = self
            .publish_revision(context, policy_id, follows, policy, &parsed)
            .await?;
        let chain = self
            .policy_chain(policy_id)
            .await?
            .ok_or_else(|| DacPolicyError::PolicyNotHeld(policy_id.to_owned()))?;
        let info = chain
            .info()
            .into_iter()
            .find(|info| info.cid == cid.to_string())
            .ok_or_else(|| DacPolicyError::PolicyNotHeld(policy_id.to_owned()))?;
        Ok(info)
    }

    /// Every revision of `policy_id` the node holds, in force first, for a
    /// caller with `DacStatus`.
    pub async fn dac_policy_revisions_as(
        &self,
        context: &RequestContext,
        policy_id: &str,
    ) -> crate::Result<Vec<acp::PolicyRevisionInfo>> {
        self.check_node_access_as(context, NodePermission::DacStatus)
            .await?;
        let chain = self
            .policy_chain(policy_id)
            .await?
            .ok_or_else(|| DacPolicyError::PolicyNotHeld(policy_id.to_owned()))?;
        Ok(chain.info())
    }

    /// Every policy the node holds, for a caller with `DacStatus`.
    pub async fn list_dac_policies_as(
        &self,
        context: &RequestContext,
    ) -> crate::Result<Vec<DacPolicy>> {
        self.check_node_access_as(context, NodePermission::DacStatus)
            .await?;
        self.dac_policies().ok_or(DacPolicyError::AcpNotAvailable)?;
        self.dac_policy_list()
            .await
            .map(|policies| policies.iter().map(|policy| (**policy).clone()).collect())
    }

    /// The policy `policy_id`, for a caller with `DacStatus`; `None` when no
    /// ACP has it.
    pub async fn get_dac_policy_as(
        &self,
        context: &RequestContext,
        policy_id: &str,
    ) -> crate::Result<Option<DacPolicy>> {
        self.check_node_access_as(context, NodePermission::DacStatus)
            .await?;
        self.dac_policies().ok_or(DacPolicyError::AcpNotAvailable)?;
        self.dac_policy(policy_id)
            .await
            .map(|policy| policy.map(|policy| (*policy).clone()))
    }

    /// Whether resource `resource_name` of policy `policy_id` can guard a
    /// collection: the policy exists and the resource has the permissions
    /// documents need. Go's `ValidateResourceInterface`.
    pub async fn validate_resource_interface(
        &self,
        policy_id: &str,
        resource_name: &str,
    ) -> crate::Result<()> {
        self.dac_policies().ok_or(DacPolicyError::AcpNotAvailable)?;
        let stored = self.dac_policy(policy_id).await?;
        Ok(
            acp::validate_resource_interface(policy_id, resource_name, stored.as_deref())
                .map_err(DacPolicyError::ResourceInterface)?,
        )
    }
}

/// `policy` read as a document policy (acp.rs's language), unchecked; its
/// refusal in the words DefraDB shows.
pub(crate) fn parse(policy: &str) -> Result<policy_text::Policy, String> {
    policy_text::parse(policy).map_err(|refusal: PolicyRefusal| refusal.to_string())
}
