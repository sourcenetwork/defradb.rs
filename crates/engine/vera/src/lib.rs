#[cfg(not(target_arch = "wasm32"))]
pub mod checkpoint;
mod dac;
mod decisions;
mod foreign;
mod provider;
mod tuning;
pub mod vera_rs;
mod ws_url;

/// A result from a Vera provider operation.
pub type Result<Value, Error = ProviderError> = std::result::Result<Value, Error>;

pub use acp::PolicyNonce;
pub use dac::VeraDocumentACP;
#[cfg(not(target_arch = "wasm32"))]
pub use foreign::ForeignHome;
pub use foreign::{ForeignPolicies, ForeignPolicyClaims};
pub use provider::{
    owed_request_digest, AcpLightClientStatus, ActorRelationshipQuery, AssignmentPosition,
    AssignmentQuery, CertifiedAssignments, ObjectRegistration, OwedCall, OwedRequestOutcome,
    ProviderError, ProviderPolicyInfo, SubjectRef, VeraProvider, MAX_REGISTRATIONS_PER_REQUEST,
};
pub use tuning::AcpTuning;
pub use vera_delegation::{PolicyAction, PolicyCommand, PolicySubject};
#[cfg(not(target_arch = "wasm32"))]
pub use vera_rs::VeraRsProvider;
