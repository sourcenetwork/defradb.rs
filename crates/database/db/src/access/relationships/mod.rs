//! The relationship collection of a document policy: a log of signed,
//! immutable operations (grants, revocations, creates, bumps), linked into
//! one DAG for the whole policy, and the view of it the permission engine
//! reads.
//!
//! An operation is a signed collection block linking exactly one signed
//! operation document, by the same signer; its identity is the block's CID.
//! It is stored only once the node holds its whole causal past, and waits
//! until then. Which operations count is decided by `relationship_log` from
//! every operation held; the tuples, owners and revisions in force that
//! follow are written to the ACP store, under the keys the engine reads, in
//! the transaction that stored the operations. A permission check reads that
//! view; it never evaluates the log.

mod api;
mod body;
mod bump;
mod cache;
mod create;
mod error;
mod held;
mod info;
mod intake;
mod judge;
mod keys;
mod materialize;
mod prepare;
mod record;
mod store;

pub use api::ReceivedOperations;
pub use body::{
    body_cid, ActionBody, BlockBody, BumpBody, CreateBody, LinkBody, OperationBlock, OperationBody,
    OperationDocument, SubjectBody, TupleBody,
};
pub use error::RelationshipError;
pub use held::HeldOperation;
pub use intake::OperationBlocks;

pub(crate) use create::{CreateOutcome, DocumentCreate};
pub(crate) use judge::{current, judge_again};
pub(crate) use materialize::engine_policy;
pub(crate) use prepare::{prepare, Prepared};
pub(crate) use record::record;
pub(crate) use store::{writing_heads, Stores};
