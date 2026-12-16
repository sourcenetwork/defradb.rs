//! The constraints a DAC policy's shape must satisfy for every node to derive
//! one answer from the same relationships, checked when a policy (or a
//! revision of one) is published, and the policy's management graph as the
//! relationship log reads it.
//!
//! 1. Management is a hierarchy: from a relation that manages R, following
//!    "is managed by", "accepts as a userset" and "reads" edges never reaches R.
//! 2. A revision is a hierarchy together with every earlier revision.
//! 3. Authority relations (read by `finalize`, by the collection `create`, or
//!    by a permission a `create` arrow reads) are owner-only, and accept only
//!    actors and usersets of owner-only, actors-only relations.
//! 4. `finalize`, and a permission a `create` arrow reads, are unions of
//!    relations; `create` and `weak_create` are unions and intersections of
//!    relations and arrows through a relation naming one resource.
//! 5. Usersets name resources of the same policy (checked with the policy's
//!    references, in `policy_yaml`).
//!
//! Before any of them, a `delete` permission carries no expression but
//! `owner`, and every relation must declare its `types`; after the
//! hierarchy, a userset in `types` must name a relation (or `owner`), never
//! another permission.

mod authority;
mod delete;
mod error;
mod expression;
mod graph;
mod management;
mod node;
mod permissions;
mod relations;
mod shapes;
mod subject_type;
mod typed;
mod usersets;

pub use delete::delete_expression_allowed;
pub use error::{CreateKind, Reader, Rejection, ShapeError, Why};
pub use graph::IMPLIED_BY_READ;
pub use management::management_revision;
pub use node::{EdgeKind, Node, Path, Step};

use graph::Graph;
use relations::Relations;
use shapes::Shapes;

use crate::policy_yaml::ParsedPolicy;

/// Check that `delete` is the owner's alone and that every relation is
/// typed, then constraints 1, 3 and 4, on `policy` alone. The policy's names
/// and references are checked before this, by `policy_yaml`.
pub fn check_policy(policy: &ParsedPolicy) -> Result<(), ShapeError> {
    delete::check_delete(policy)?;
    typed::check_types(policy)?;
    if let Some(path) = Graph::of(policy)?.cycle() {
        return Err(Rejection::NotHierarchy(path).into());
    }
    usersets::check_usersets(policy)?;
    let shapes = Shapes::of(policy)?;
    authority::check_authority(&Relations::of(policy), &shapes.authority(policy)?)
}

/// Check `revision`, a new revision of a policy whose earlier revisions are
/// `earlier`, oldest first: alone, and then together with them (constraint 2,
/// and constraint 3 over the joined `manages` and `types` of every relation
/// any of them treats as an authority relation).
pub fn check_revision(
    earlier: &[&ParsedPolicy],
    revision: &ParsedPolicy,
) -> Result<(), ShapeError> {
    check_policy(revision)?;
    let together = |error: ShapeError| -> ShapeError { Rejection::Revisions(error).into() };
    let mut graph = Graph::of(revision)?;
    let mut relations = Relations::of(revision);
    let mut authority = Shapes::of(revision)?.authority(revision)?;
    for policy in earlier {
        graph.join(Graph::of(policy).map_err(together)?);
        relations.join(Relations::of(policy));
        let shapes = Shapes::of(policy).map_err(together)?;
        for (node, reader) in shapes.authority(policy).map_err(together)? {
            authority.entry(node).or_insert(reader);
        }
    }
    if let Some(path) = graph.cycle() {
        return Err(together(Rejection::NotHierarchy(path).into()));
    }
    authority::check_authority(&relations, &authority).map_err(together)
}
