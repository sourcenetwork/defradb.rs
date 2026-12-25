//! DAC policies: adding one (Go's `AddDACPolicy`), reading them, and checking
//! a collection's policy against them; and the document actor relationships
//! those policies define. One entry point per operation, which every edge
//! calls.

mod client;
mod error;
mod policies;

use std::sync::Arc;

use acp::nac::NodePermission;
use acp::policy_yaml::{self, ParsedPolicy};
use acp::{LightClientStatus, Policy, PolicyNonce};
use defra_core::RequestContext;
use query::prepared::PreparedInputMemo;

use crate::database::DB;

pub use client::{
    settle_owed_changes, DocAcpError, DocRelationship, DocumentRelationships, RelationshipChange,
    OWED_SETTLE_DEADLINE,
};
pub use error::{DacPolicyCause, DacPolicyError};
pub use policies::DacPolicies;

/// The counter a policy is built with before a remote ACP names it: the
/// remote ACP assigns the ID, so this value never reaches storage.
const UNASSIGNED_ID_COUNTER: u64 = 1;

/// What a caller's policy ID is made from, beyond the definition.
#[derive(Clone, Copy)]
enum IdSeed {
    /// The ACP's own choice: the local store's next counter, or the remote
    /// ACP's random nonce.
    Next,
    /// A local ACP's counter.
    Counter(u64),
    /// A remote ACP's nonce.
    Nonce(PolicyNonce),
}

impl DB {
    /// Install the node's DAC policies. First call wins; install them where
    /// the document ACP is installed.
    pub fn set_dac_policies(&self, policies: Arc<DacPolicies>) {
        let _ = self.dac_policies.set(policies);
    }

    /// The node's DAC policies; `None` when it runs without document ACP.
    pub fn dac_policies(&self) -> Option<&Arc<DacPolicies>> {
        self.dac_policies.get()
    }

    /// Add the YAML `policy` as the identity acting in `context`, its
    /// creator, and return its ID. Go's `AddDACPolicy`.
    pub async fn add_dac_policy_as(
        &self,
        context: &RequestContext,
        policy: &str,
    ) -> crate::Result<String> {
        Ok(self.add_policy(context, policy, IdSeed::Next).await?)
    }

    /// [`Self::add_dac_policy_as`] with the local policy ID built from
    /// `counter`, so nodes with different histories derive the same ID for
    /// the same policy. Local ACP only: a remote ACP refuses it.
    pub async fn add_dac_policy_with_counter_as(
        &self,
        context: &RequestContext,
        policy: &str,
        counter: u64,
    ) -> crate::Result<String> {
        Ok(self
            .add_policy(context, policy, IdSeed::Counter(counter))
            .await?)
    }

    /// [`Self::add_dac_policy_as`] with the remote ACP's policy ID derived
    /// from `nonce`: vera.rs names a policy by its definition, its creator
    /// and the nonce, so the caller knows the ID before it exists. Sent again
    /// with the same nonce, it returns the same policy and makes no second
    /// one; that is how a host adopts a policy its deployment was seeded
    /// with. Remote ACP only: a local ACP refuses it.
    pub async fn add_dac_policy_with_nonce_as(
        &self,
        context: &RequestContext,
        policy: &str,
        nonce: PolicyNonce,
    ) -> crate::Result<String> {
        Ok(self
            .add_policy(context, policy, IdSeed::Nonce(nonce))
            .await?)
    }

    /// Checked in Go's order: node access, an ACP, a creator, a policy;
    /// then whether the ACP can make the ID from `seed`. A remote ACP
    /// creates the policy and the node keeps a copy, so the collections and
    /// documents that name it are checked locally.
    async fn add_policy(
        &self,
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
        let parsed = parse(policy).map_err(failed)?;

        let Some(remote) = policies.remote_policies() else {
            let counter = match seed {
                IdSeed::Counter(counter) => counter,
                IdSeed::Next => policies
                    .store()
                    .next_policy_counter()
                    .await
                    .map_err(|e| failed(e.to_string()))?,
                IdSeed::Nonce(_) => return Err(DacPolicyError::NonceNeedsRemoteAcp),
            };
            let mut built = build(&parsed, counter).map_err(failed)?;
            policies
                .record_author(&mut built, creator)
                .await
                .map_err(|error| failed(error.to_string()))?;
            policies.keep(&mut built).await.map_err(failed)?;
            return Ok(built.id);
        };
        let remote_failed = |source: acp::Error| DacPolicyError::AddFailed {
            source: source.into(),
            acp: policies.kind(),
            creator: creator.to_owned(),
        };
        let mut built = build(&parsed, UNASSIGNED_ID_COUNTER).map_err(failed)?;
        built.validate().map_err(|e| failed(e.to_string()))?;
        built.validate_dpi().map_err(|e| failed(e.to_string()))?;
        let nonce = match seed {
            IdSeed::Next => None,
            IdSeed::Nonce(nonce) => Some(nonce),
            IdSeed::Counter(_) => return Err(DacPolicyError::CounterNeedsLocalAcp),
        };
        let policy_id = remote
            .add_policy(creator, policy, nonce)
            .await
            .map_err(remote_failed)?;
        built.id = policy_id.clone();
        policies
            .record_author(&mut built, creator)
            .await
            .map_err(|error| failed(error.to_string()))?;
        policies.keep(&mut built).await.map_err(failed)?;
        Ok(policy_id)
    }

    /// Every policy the node holds, for a caller with `DacStatus`.
    pub async fn list_dac_policies_as(
        &self,
        context: &RequestContext,
    ) -> crate::Result<Vec<Policy>> {
        self.check_node_access_as(context, NodePermission::DacStatus)
            .await?;
        self.dac_policies()
            .ok_or(DacPolicyError::AcpNotAvailable)?
            .list()
            .await
    }

    /// The policy `policy_id`, for a caller with `DacStatus`; `None` when no
    /// ACP has it.
    pub async fn get_dac_policy_as(
        &self,
        context: &RequestContext,
        policy_id: &str,
    ) -> crate::Result<Option<Policy>> {
        self.check_node_access_as(context, NodePermission::DacStatus)
            .await?;
        self.dac_policies()
            .ok_or(DacPolicyError::AcpNotAvailable)?
            .get(policy_id)
            .await
    }

    /// The remote ACP's light client status, for a caller with `DacStatus`.
    pub async fn acp_light_client_status_as(
        &self,
        context: &RequestContext,
    ) -> crate::Result<LightClientStatus> {
        self.check_node_access_as(context, NodePermission::DacStatus)
            .await?;
        Ok(self
            .dac_policies()
            .ok_or(DacPolicyError::AcpNotAvailable)?
            .remote_policies()
            .ok_or(DacPolicyError::NoLightClient)?
            .light_client_status()
            .map_err(|source| DacPolicyError::LightClient(source.into()))?)
    }

    /// Return assignments only for the authenticated subject.
    pub async fn certified_assignments_as(
        &self,
        context: &RequestContext,
        query: &acp::AssignmentQuery,
    ) -> crate::Result<acp::CertifiedAssignments> {
        self.check_node_access_as(context, NodePermission::DacStatus)
            .await?;
        if context.identity().filter(|identity| !identity.is_empty())
            != Some(query.subject.as_str())
        {
            return Err(DacPolicyError::AssignmentSubject.into());
        }
        self.dac_policies()
            .ok_or(DacPolicyError::AcpNotAvailable)?
            .remote_policies()
            .ok_or(DacPolicyError::NoLightClient)?
            .certified_assignments(query)
            .await
            .map_err(|error| match error {
                acp::Error::AssignmentRead(source) => DacPolicyError::Assignments(source).into(),
                other => crate::Error::DocumentAcp(other),
            })
    }

    /// Whether resource `resource_name` of policy `policy_id` can guard a
    /// collection: the policy exists and the resource has the permissions
    /// documents need. Go's `ValidateResourceInterface`.
    pub async fn validate_resource_interface(
        &self,
        policy_id: &str,
        resource_name: &str,
    ) -> crate::Result<()> {
        let stored = self
            .dac_policies()
            .ok_or(DacPolicyError::AcpNotAvailable)?
            .get(policy_id)
            .await?;
        Ok(
            acp::validate_resource_interface(policy_id, resource_name, stored.as_ref())
                .map_err(DacPolicyError::ResourceInterface)?,
        )
    }

    /// [`Self::validate_resource_interface`] with the policy read in the
    /// transaction `view` belongs to, so it is the one the binding commits
    /// against. A policy absent there is asked of the remote ACP when the node
    /// has one. With `inputs`, that fetch is made outside the transaction, which
    /// keeps the copy, and the request runs again to find it, so the
    /// transaction never writes a policy it has read. Without them (an explicit
    /// transaction) there is no outside to fetch in, and a policy the node does
    /// not hold is refused rather than bound under a body it never held.
    pub(crate) async fn validate_resource_interface_in_txn(
        &self,
        view: datastore::NamespaceView,
        inputs: Option<&PreparedInputMemo>,
        policy_id: &str,
        resource_name: &str,
    ) -> crate::Result<()> {
        let policies = self.dac_policies().ok_or(DacPolicyError::AcpNotAvailable)?;
        let mut stored = policies.get_in_txn(view, policy_id).await?;
        if stored.is_none() && policies.remote_policies().is_some() {
            stored = match inputs {
                Some(inputs) => inputs.dac_policy(policy_id)?,
                None => {
                    return Err(DacPolicyError::RemotePolicyNotHeld {
                        policy_id: policy_id.to_owned(),
                    }
                    .into())
                }
            };
        }
        Ok(
            acp::validate_resource_interface(policy_id, resource_name, stored.as_ref())
                .map_err(DacPolicyError::ResourceInterface)?,
        )
    }

    /// Whether the identity acting in `context` may attach policy
    /// `policy_id` with `@policy`: the policy's author, or an identity
    /// holding the node `add-dac-policy` grant (the node's own identity holds
    /// it, and a node without NAC enforces no grant). A policy this node
    /// holds no author for, such as one only a remote ACP has, needs the
    /// grant.
    ///
    /// A missing policy answers `Ok`: this check is always paired with
    /// [`Self::validate_resource_interface`], which names the missing policy,
    /// so there is no author to hold the caller to and no second refusal to
    /// write.
    ///
    /// This is the early refusal, before a transaction opens; the grant is
    /// read again in the transaction that commits the binding by
    /// [`Self::validate_policy_attachment_in_txn`].
    pub(crate) async fn validate_policy_attachment(
        &self,
        context: &RequestContext,
        policy_id: &str,
    ) -> crate::Result<()> {
        if !self
            .policy_attachment_needs_grant(context, policy_id, Lookup::Remote)
            .await?
        {
            return Ok(());
        }
        self.check_node_access_as(context, NodePermission::DacPolicyAdd)
            .await
            .map_err(|error| policy_attachment_refusal(error, policy_id))
    }

    /// [`Self::validate_policy_attachment`] read in the transaction `view`
    /// belongs to: the grant fallback is the transaction's own read, so a
    /// revocation that commits first aborts the attempt.
    ///
    /// The policy's author is read in `view` as well, so the author and the
    /// grant both come from the transaction that commits the binding, and a
    /// change to either aborts it. It asks no remote ACP, which a transaction
    /// must not: a policy `view` does not hold has no author to recognise the
    /// caller by, so it needs the grant, which also refuses a policy that is
    /// not there rather than leaving it to a second read to find it.
    pub(crate) async fn validate_policy_attachment_in_txn(
        &self,
        context: &RequestContext,
        view: datastore::NamespaceView,
        policy_id: &str,
    ) -> crate::Result<()> {
        if !self
            .policy_attachment_needs_grant(context, policy_id, Lookup::InTxn(view.clone()))
            .await?
        {
            return Ok(());
        }
        self.check_node_access_in_txn(context, view, NodePermission::DacPolicyAdd)
            .await
            .map_err(|error| policy_attachment_refusal(error, policy_id))
    }

    /// Whether attaching `policy_id` needs the node grant: no policy lookup,
    /// a missing policy (named by the resource-interface check beside this
    /// one), or an acting caller who recorded it all answer `false`.
    async fn policy_attachment_needs_grant(
        &self,
        context: &RequestContext,
        policy_id: &str,
        lookup: Lookup,
    ) -> crate::Result<bool> {
        let Some(policies) = self.dac_policies() else {
            return Ok(false);
        };
        let policy = match lookup {
            Lookup::Remote => policies.get(policy_id).await?,
            Lookup::InTxn(view) => match policies.get_in_txn(view, policy_id).await? {
                None => return Ok(true),
                held => held,
            },
        };
        let Some(policy) = policy else {
            return Ok(false);
        };
        let is_author = context
            .identity()
            .filter(|identity| !identity.is_empty())
            .is_some_and(|caller| policy.author.as_deref() == Some(caller));
        Ok(!is_author)
    }
}

/// Where an attachment check looks a policy up.
enum Lookup {
    /// The local copy, then the remote ACP, whose copy is kept locally.
    Remote,
    /// The local copy, read in a transaction.
    InTxn(datastore::NamespaceView),
}

/// Map a missing node grant for [`NodePermission::DacPolicyAdd`] to the
/// attachment refusal, keeping any other error as it is.
fn policy_attachment_refusal(error: crate::Error, policy_id: &str) -> crate::Error {
    match error {
        crate::Error::NotAuthorized { .. } => DacPolicyError::NotPolicyAuthor {
            policy_id: policy_id.to_owned(),
        }
        .into(),
        error => error,
    }
}

/// `policy` parsed and checked as Go's ACP checks it before storing it.
fn parse(policy: &str) -> Result<ParsedPolicy, String> {
    policy_yaml::check_duplicate_yaml_keys(policy).map_err(|error| error.to_string())?;
    let parsed = policy_yaml::parse_policy_yaml(policy).map_err(|error| error.to_string())?;
    if parsed.name.is_empty() {
        return Err("name required".to_owned());
    }
    policy_yaml::validate_policy_expressions(&parsed).map_err(|error| error.to_string())?;
    Ok(parsed)
}

fn build(parsed: &ParsedPolicy, counter: u64) -> Result<Policy, String> {
    policy_yaml::build_policy(parsed, counter).map_err(|e| format!("invalid policy: {e}"))
}
