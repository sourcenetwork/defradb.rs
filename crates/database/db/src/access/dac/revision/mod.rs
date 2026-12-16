//! A policy as a chain of signed revisions. The genesis carries the
//! definition, the owner and a nonce; every later revision names the policy
//! and the one revision it follows. Only the owner signs revisions. The
//! policy ID is derived from the genesis's CID and its nonce, so it commits
//! to the owner.

mod body;
mod chain;
mod keys;
mod store;

pub use body::{policy_id, PolicyRevision, RevisionBody};
pub use chain::PolicyChain;
pub(crate) use store::{held_chain, held_policies, holds_policy, put_revision};
