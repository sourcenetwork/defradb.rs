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
    /// Neither the acting identity's key nor the node's is held, so the
    /// revision cannot be signed.
    #[error("a policy revision must be signed by its owner, but the node holds no key for {0} and has no identity of its own")]
    NoSigner(String),
    /// The node holds no genesis of the policy.
    #[error("policy {0} is not held")]
    PolicyNotHeld(String),
    /// A revision text is not a CID.
    #[error("invalid revision CID '{text}': {reason}")]
    InvalidRevisionCid { text: String, reason: String },
    /// The revision to follow is not one of the policy's held revisions.
    #[error("revision {revision} of policy {policy_id} is not held")]
    RevisionNotHeld { policy_id: String, revision: String },
    /// The revision to follow lost a fork.
    #[error(
        "revision {revision} of policy {policy_id} lost a fork, and no revision may follow it"
    )]
    FollowsVoid { policy_id: String, revision: String },
    /// Someone other than the policy's owner publishes the revision.
    #[error("only the owner of policy {policy_id} publishes its revisions: the owner is {owner}, but this revision is published by {caller}")]
    NotPolicyOwner {
        policy_id: String,
        owner: String,
        caller: String,
    },
    /// The revision breaks a rule on its own or with the revisions it follows.
    #[error("failed to publish a revision of policy {policy_id}: {reason}")]
    RevisionRefused { policy_id: String, reason: String },
    /// A submitted signed revision is refused, as a peer would refuse it.
    #[error("{0}")]
    SignedRefused(String),
    /// A signed record could not be made or read.
    #[error(transparent)]
    Signed(#[from] crate::access::signed::SignedError),
    /// The caller may not run the operation.
    #[error(transparent)]
    Db(#[from] Error),
}
