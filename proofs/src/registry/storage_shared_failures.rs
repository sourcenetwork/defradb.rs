use super::{Axis::*, Property, Tier::*};

/// The crates this family's models cover.
pub(super) const CRATES: &str = "storage";

pub(super) const PROPERTIES: &[Property] = &[Property {
    family: "Storage shared failures",
    name: "cloning retains the cause and frozen comparison facts",
    axis: Lean,
    anchor: "crates/engine/storage/src/corekv/shared_failure.rs SharedFailure::new, SharedFailure::eq; crates/engine/storage/src/corekv/errors.rs Error::from, Error::retry_payload",
    model_ref: "SharedFailure.shared_failure_clone_retains_cause / shared_failure_clone_retains_key / same_failure_key_symmetric / same_failure_key_transitive (lake build)",
    tiers: &[Boundary],
    bound_by: "crates/engine/storage/src/corekv/shared_failure.rs cloned_cid_failures_keep_the_same_typed_cause, cid_io_equality_uses_the_frozen_kind_and_message",
}];
