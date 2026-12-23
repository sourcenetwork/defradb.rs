//! The valid set of a policy's relationship log, with no storage and no I/O.
//!
//! Given the operations of a relationship log (grants, revocations, creates
//! and bumps, each with its parents and author), the policy revisions in
//! force and the collections that use the policy, this computes which
//! operations count, which are final, which a node refuses on arrival, and
//! the tuples the valid ones give. A pinned view is evaluated by the same
//! function on a causally closed subset.
//!
//! Two tiers. A final operation (a strong create, the owner's operations on
//! an object whose create is final, the collection owner's bumps) is never
//! void. Every other operation is void when something it relied on was
//! withdrawn by an operation that had not seen it: a grant by a revocation,
//! its policy revision by a bump.
//!
//! The result is a function of the set of operations alone: operations are
//! numbered in a causal order that no result depends on, and every result is
//! an ordered set.
//!
//! [`Chain`] is the fork rule that picks the revisions in force, and a
//! collection's versions in force, from those a node holds.

mod binding;
mod bitset;
mod chain;
mod closure;
mod context;
mod create_rule;
mod creates;
mod document;
mod domain;
mod error;
mod evaluation;
mod evaluator;
mod facts;
mod finality;
mod log;
mod operation;
mod past;
mod permission_expr;
mod reach;
mod revision;
mod state;
mod view;
mod well_formed;

pub use chain::Chain;
pub use closure::{default_of, implied_by, DECRYPT, IMPLIED_BY_READ, READ, SHARE};
pub use context::{Collection, Context};
pub use create_rule::{CreateExpr, CreateRule};
pub use document::{DocBlock, Document, DocumentJudgement, Outcome, Refusal, Verdict, Wait};
pub use domain::{Domain, Key};
pub use error::{Error, Result};
pub use evaluation::Evaluation;
pub use evaluator::{evaluate, Evaluator};
pub use log::Log;
pub use operation::{Action, Bump, Create, Link, Operation, Subject, Tuple};
pub use permission_expr::{PermissionExpr, FINALIZE, WRITE};
pub use revision::{RelationRules, ResourceRules, Revision};
pub use state::{Added, LogState};

/// The relation every object has: its owner, the author of its counting
/// create, or a collection's given owner. A userset of it (`group->owner`)
/// holds exactly that owner; no operation grants or revokes it.
pub const OWNER: &str = "owner";
