//! Vera delegations, made without the provider.
//!
//! A client that acts through a node's vera.rs ACP signs delegations for the
//! node's worker: a plain one for every policy command
//! ([`caller_delegation`]), or, with the `policy-commands` feature, one bound
//! to a single command (`request_delegation`, `RequestBinding`) by its digest
//! (`request_digest`). This crate builds both, checks each signature as
//! vera.rs would before a token leaves it ([`signer::admission`]), and with
//! that feature holds the typed policy commands those digests are computed
//! from. It depends on neither the vera.rs client nor a network runtime; the
//! `vera` crate's provider builds on it and re-exports these names.
//!
//! Fallible APIs return [`Result`]. [`Error`] distinguishes token failures,
//! policy commands, policy IDs, and signer failures without changing their
//! diagnostic messages.

#[cfg(feature = "policy-commands")]
pub mod abi;
pub mod bearer;
#[cfg(feature = "policy-commands")]
mod command_digest;
#[cfg(feature = "policy-commands")]
mod command_error;
pub mod did_spelling;
#[cfg(feature = "policy-commands")]
pub mod policy_cmd;
#[cfg(feature = "policy-commands")]
mod policy_command;
#[cfg(feature = "policy-commands")]
mod policy_id;
pub mod signer;
mod subject_ref;
#[cfg(any(test, feature = "testing"))]
pub mod testing;

pub use bearer::{caller_delegation, BearerError};
#[cfg(feature = "policy-commands")]
pub use bearer::{request_delegation, request_delegation_at, RequestBinding, MAX_REQUEST_LIFETIME};
#[cfg(feature = "policy-commands")]
pub use command_digest::request_digest;
#[cfg(feature = "policy-commands")]
pub use command_error::CommandError;
#[cfg(feature = "policy-commands")]
pub use policy_command::{PolicyAction, PolicyCommand, PolicySubject};
#[cfg(feature = "policy-commands")]
pub use policy_id::{parse_policy_id, PolicyIdError};
pub use signer::{
    signature_from_der, DelegationAlgorithm, DelegationSigner, Ed25519Signer, P256Signer,
    Secp256k1Signer, SignerError,
};
pub use subject_ref::SubjectRef;
pub use vera_crypto::jwt::DelegationScope;

/// A failure to build a delegation, use its signer, or encode its policy command.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum Error {
    #[error(transparent)]
    Bearer(#[from] BearerError),
    #[cfg(feature = "policy-commands")]
    #[error(transparent)]
    Command(#[from] CommandError),
    #[cfg(feature = "policy-commands")]
    #[error(transparent)]
    PolicyId(#[from] PolicyIdError),
    #[error(transparent)]
    Signer(#[from] SignerError),
}

/// The result of a fallible delegation operation.
pub type Result<T, E = Error> = std::result::Result<T, E>;
