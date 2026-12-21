//! Vera delegations, made without the provider.
//!
//! A client that acts through a node's vera.rs ACP signs delegations for the
//! node's worker: a plain one for every policy command
//! ([`caller_delegation`]), or one bound to a single command
//! ([`request_delegation`], [`RequestBinding`]) by its digest. This crate
//! builds both and checks each signature as vera.rs would before a token leaves
//! it ([`signer::admission`]). With the `policy-cmd` feature enabled, it also
//! holds the typed policy commands, policy IDs, ACP precompile ABI, and command
//! digests (`request_digest`). It depends on neither the vera.rs client nor a
//! network runtime; the `vera` crate's provider builds on it and re-exports
//! these names.
//!
//! Fallible APIs return [`Result`]. [`Error`] distinguishes token failures,
//! signer failures, and (under `policy-cmd`) policy commands and policy IDs
//! without changing their diagnostic messages.

#[cfg(feature = "policy-cmd")]
pub mod abi;
pub mod bearer;
#[cfg(feature = "policy-cmd")]
mod command_digest;
#[cfg(feature = "policy-cmd")]
mod command_error;
pub mod did_spelling;
#[cfg(feature = "policy-cmd")]
pub mod policy_cmd;
#[cfg(feature = "policy-cmd")]
mod policy_command;
#[cfg(feature = "policy-cmd")]
mod policy_id;
pub mod signer;
#[cfg(feature = "policy-cmd")]
mod subject_ref;
#[cfg(any(test, feature = "testing"))]
pub mod testing;

pub use bearer::{
    caller_delegation, request_delegation, request_delegation_at, BearerError, RequestBinding,
    MAX_REQUEST_LIFETIME,
};
#[cfg(feature = "policy-cmd")]
pub use command_digest::request_digest;
#[cfg(feature = "policy-cmd")]
pub use command_error::CommandError;
#[cfg(feature = "policy-cmd")]
pub use policy_command::{PolicyAction, PolicyCommand, PolicySubject};
#[cfg(feature = "policy-cmd")]
pub use policy_id::{parse_policy_id, PolicyIdError};
pub use signer::{
    signature_from_der, DelegationAlgorithm, DelegationSigner, Ed25519Signer, P256Signer,
    Secp256k1Signer, SignerError,
};
#[cfg(feature = "policy-cmd")]
pub use subject_ref::SubjectRef;
pub use vera_crypto::jwt::DelegationScope;

/// A failure to build a delegation, use its signer, or encode its policy command.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum Error {
    #[error(transparent)]
    Bearer(#[from] BearerError),
    #[cfg(feature = "policy-cmd")]
    #[error(transparent)]
    Command(#[from] CommandError),
    #[cfg(feature = "policy-cmd")]
    #[error(transparent)]
    PolicyId(#[from] PolicyIdError),
    #[error(transparent)]
    Signer(#[from] SignerError),
}

/// The result of a fallible delegation operation.
pub type Result<T, E = Error> = std::result::Result<T, E>;
