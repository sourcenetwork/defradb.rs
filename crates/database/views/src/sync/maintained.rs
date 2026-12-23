//! Which of a view's generations take other nodes' versions
//! (`defra.view.sync.admission.maintained_refusal`, `ViewEligibility`'s
//! `HeldBack`, `ViewEligibilityRule`'s `admitsInto`). Until admission on
//! maintaining nodes is built (#4716), a generation a rebuild fills from this
//! node's sources, and the output it produced, take no version from another
//! node. The role belongs to each live generation, the served one and the one
//! being built, each with its own role from `h/vg/`, not to the node: only a
//! view-only generation takes them, so a node changing role takes a version
//! into the generation of the view-only role only (`ViewRoleChange`).

use crate::generation::{Generation, GenerationRecord};
use crate::role::ViewRole;

/// The live generations of `record` that take versions from other nodes,
/// the serving one first.
pub fn taking_generations(record: &GenerationRecord) -> impl Iterator<Item = &Generation> {
    [record.serving.as_ref(), record.building.as_ref()]
        .into_iter()
        .flatten()
        .filter(|generation| generation.role == ViewRole::ViewOnly)
}

/// Whether this node maintains the view whose generations `record` holds,
/// and so takes none of its versions from other nodes: every live generation
/// maintains it (`ViewEligibilityRule`'s `gens.all (·.maintained)`). With no
/// live generation, `role_now`, the role a build starting now would take,
/// decides.
pub fn maintained_here(record: &GenerationRecord, role_now: ViewRole) -> bool {
    if record.serving.is_none() && record.building.is_none() {
        return role_now == ViewRole::Maintains;
    }
    taking_generations(record).next().is_none()
}
