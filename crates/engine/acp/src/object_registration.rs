//! Several objects registered to one owner in one go.
//!
//! An external provider applies a registration as one request, and a request
//! costs it a block. The registrations one transaction makes for one owner
//! go together ([`crate::DocumentACP::register_objects`]), as one list the
//! provider applies in order, all or none. A provider that cannot apply a
//! list sends them one at a time, so a failure names the prefix it applied.

use crate::error::Error;
use crate::DerivedRelationship;

/// One object an owner is registered for: a document (its DocID) or a
/// branchable collection (its collection ID).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct AcpObject<'a> {
    pub policy_id: &'a str,
    pub resource: &'a str,
    pub object_id: &'a str,
    /// What a document carries through its `@policy(relation:)` fields,
    /// registered with it (see [`crate::DocumentACP::register_doc_object`]);
    /// empty for a collection and for an ungated document.
    pub relationships: &'a [DerivedRelationship],
}

impl<'a> AcpObject<'a> {
    /// An object registered with no derived relationships.
    pub fn new(policy_id: &'a str, resource: &'a str, object_id: &'a str) -> Self {
        Self {
            policy_id,
            resource,
            object_id,
            relationships: &[],
        }
    }
}

/// Where a list of registrations stopped: the objects before `index` are
/// registered, the one at `index` failed with `error`, and the ones after it
/// were not tried.
#[derive(Debug, thiserror::Error)]
#[error("registration failed at index {index}: {error}")]
pub struct RegistrationFailure {
    pub index: usize,
    #[source]
    pub error: Error,
}

impl RegistrationFailure {
    pub fn new(index: usize, error: Error) -> Self {
        Self { index, error }
    }
}

impl From<RegistrationFailure> for Error {
    fn from(failure: RegistrationFailure) -> Self {
        Self::Registration(Box::new(failure))
    }
}

/// A registration result plus provider evidence attributable to this call.
pub struct ViewRegistrationAnswer {
    pub result: crate::Result<()>,
    /// Positions this call created, not objects that were already held.
    pub created: Vec<usize>,
    /// Positions for which the provider cannot attribute the registration.
    pub unattributed: Vec<usize>,
    /// Exact certified Vera submissions, indexed by the objects they created.
    pub receipts: Vec<(usize, VeraRegistrationReceipt)>,
}

/// The identity of a verified successful Vera execution, not replay authority.
#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct VeraRegistrationReceipt {
    pub deployment: u64,
    pub submission: [u8; 32],
    pub revision: u64,
    pub sequence: u64,
}
