use super::{Axis, Property, Tier};

pub(super) const CRATES: &str = "storage";
const ANCHOR: &str =
    "crates/engine/storage/src/backends/regolith/rewrite/protocol.rs RewriteLock::take, lock_error";
const CASES: &str = "crates/engine/storage/src/backends/regolith/rewrite/protocol.rs a_lock_file_failure_is_not_a_competing_rewrite";

pub(super) const PROPERTIES: &[Property] = &[
    Property {
        family: "RewriteLockError",
        name: "busy / cause",
        axis: Axis::Lean,
        anchor: ANCHOR,
        model_ref: "RewriteLockError.busy / RewriteLockError.cause",
        tiers: &[Tier::Contract],
        bound_by: CASES,
    },
    Property {
        family: "RewriteLockError",
        name: "INV_Diagnosis",
        axis: Axis::Tla,
        anchor: ANCHOR,
        model_ref: "MC_RewriteLockError_{Green,Red_Wait,Red_Busy,Red_Path,Red_Cause}.cfg",
        tiers: &[Tier::Contract],
        bound_by: CASES,
    },
];
