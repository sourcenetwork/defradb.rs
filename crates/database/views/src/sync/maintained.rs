//! Which of a view's generations take other nodes' versions
//! (`defra.view.sync.admission.maintained_refusal`, `ViewEligibility`'s
//! `HeldBack`). Until admission on maintaining nodes is built (#4716), a
//! generation a rebuild fills from this node's sources, and the output it
//! produced, take no version from another node: only a switch's generation
//! does, and the output a rebuild produced while the switch replacing it is
//! filling, since the node no longer maintains the view.

use crate::generation::{Generation, GenerationRecord};
use crate::role::ViewRole;

/// The live generations of `record` that take versions from other nodes,
/// the serving one first.
pub fn taking_generations(record: &GenerationRecord) -> impl Iterator<Item = &Generation> {
    let switching = record
        .building
        .as_ref()
        .is_some_and(|building| building.role == ViewRole::ViewOnly);
    let serving = record
        .serving
        .as_ref()
        .filter(|serving| switching || serving.role == ViewRole::ViewOnly);
    let building = record
        .building
        .as_ref()
        .filter(|building| building.role == ViewRole::ViewOnly);
    serving.into_iter().chain(building)
}

/// Whether this node maintains the view whose generations `record` holds,
/// and so takes none of its versions from other nodes: no live generation
/// takes them. With no live generation, `role_now`, the role a build
/// starting now would take, decides.
pub fn maintained_here(record: &GenerationRecord, role_now: ViewRole) -> bool {
    if record.serving.is_none() && record.building.is_none() {
        return role_now == ViewRole::Maintains;
    }
    taking_generations(record).next().is_none()
}
