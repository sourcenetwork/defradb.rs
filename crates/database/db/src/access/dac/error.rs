use crate::error::Error;

/// A policy refusal supplied by a provider or an existing local message.
#[derive(Debug, thiserror::Error)]
pub enum DacPolicyCause {
    #[error("{0}")]
    Message(String),
    #[error("{0}")]
    Acp(#[source] Box<acp::Error>),
}

impl From<String> for DacPolicyCause {
    fn from(message: String) -> Self {
        Self::Message(message)
    }
}

impl From<acp::Error> for DacPolicyCause {
    fn from(source: acp::Error) -> Self {
        Self::Acp(Box::new(source))
    }
}

/// Why a DAC policy operation was refused or failed. Each refusal Go's
/// DefraDB has carries Go's text.
#[derive(Debug, thiserror::Error)]
pub enum DacPolicyError {
    /// The node runs without document ACP.
    #[error("operation requires ACP, but ACP not available")]
    AcpNotAvailable,
    /// No identity acts in the request: a policy needs a creator.
    #[error("policy creator can not be empty")]
    CreatorEmpty,
    /// The policy text is empty.
    #[error("policy data can not be empty")]
    DataEmpty,
    /// The ACP refused or failed to store the policy.
    #[error("failed to add policy with acp: {source}. Type: {acp}, CreatorID: {creator}")]
    AddFailed {
        #[source]
        source: DacPolicyCause,
        acp: &'static str,
        creator: String,
    },
    /// A counter makes a local ACP's policy ID; the remote ACP (vera.rs)
    /// derives its IDs from the definition, the creator and a nonce.
    #[error("a policy counter makes a local ACP's policy ID; the remote ACP derives its IDs from a nonce")]
    CounterNeedsLocalAcp,
    /// A nonce makes a remote ACP's policy ID; a local ACP numbers its
    /// policies, as Go's does.
    #[error("a policy nonce makes a remote ACP's policy ID; the local ACP numbers its policies")]
    NonceNeedsRemoteAcp,
    /// The policy store could not be read for policy `policy_id`.
    #[error("policy validation failed with acp: {source}. PolicyID: {policy_id}")]
    Lookup {
        #[source]
        source: DacPolicyCause,
        policy_id: String,
    },
    /// The policy store could not be listed.
    #[error("failed to list policies: {0}")]
    List(String),
    /// The policy or resource a collection names does not satisfy Go's
    /// resource interface.
    #[error("{0}")]
    ResourceInterface(#[source] acp::Error),
    /// An explicit transaction names a policy only the remote ACP holds. A
    /// transaction asks no remote ACP, and registering documents under a
    /// policy the node does not hold would store a default one in its place.
    #[error(
        "policy {policy_id} is held only by the remote ACP: use it once outside an explicit transaction so the node fetches and keeps it first"
    )]
    RemotePolicyNotHeld { policy_id: String },
    /// The caller did not add policy `policy_id` and holds no node
    /// `add-dac-policy` grant, so it may not attach it with `@policy`.
    #[error(
        "not authorized to attach policy {policy_id}: this caller did not add it, and holds no add-dac-policy grant"
    )]
    NotPolicyAuthor { policy_id: String },
    /// The node's ACP has no light client.
    #[error("ACP light client status is not available for this ACP backend")]
    NoLightClient,
    /// The light client could not report its status.
    #[error("failed to get ACP light client status: {0}")]
    LightClient(#[source] DacPolicyCause),
    #[error("certified assignment discovery requires the subject's identity")]
    AssignmentSubject,
    #[error("failed to read certified assignments: {0}")]
    Assignments(#[source] acp::AssignmentReadError),
    /// The caller may not run the operation.
    #[error(transparent)]
    Db(#[from] Error),
}
