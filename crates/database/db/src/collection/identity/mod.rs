//! A collection with a policy is bound to its owner and its policy. Its ID
//! commits to the owner (the DID that signs its first version), the policy,
//! the resource and a nonce. Each of its versions is a signed record naming
//! the version's definition and the policy revision it is on, and the version
//! it follows; the fork rule settles them as it settles a policy's revisions.

mod body;
mod keys;
mod later;
mod lookup;
mod pin;
mod prepare;
mod store;

pub use body::{CollectionVersionRecord, VersionBody};
pub use lookup::{AcpDomain, PolicyLookup};
pub(crate) use pin::pin_engine_revision;
pub(crate) use prepare::{PolicyIdentity, SignedVersion};
pub(crate) use store::put_version;
