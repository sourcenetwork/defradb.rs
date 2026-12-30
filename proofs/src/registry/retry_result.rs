use super::{Axis, Property, Tier};

pub(super) const CRATES: &str = "storage";
const ANCHOR: &str = "crates/engine/storage/src/corekv/transact.rs transact, Checked::run";
const CASES: &str = "crates/engine/storage/src/corekv/transact.rs a_mismatched_result_cannot_commit_writes_or_hooks";

pub(super) const PROPERTIES: &[Property] = &[
    Property {
        family: "RetryResult",
        name: "wrong / winner / conflict",
        axis: Axis::Lean,
        anchor: ANCHOR,
        model_ref: "RetryResult.wrong / RetryResult.winner / RetryResult.conflict",
        tiers: &[Tier::Contract],
        bound_by: CASES,
    },
    Property {
        family: "RetryResult",
        name: "INV_Commit",
        axis: Axis::Tla,
        anchor: ANCHOR,
        model_ref: "MC_RetryResult_{Green,Red_Late,Red_Hooks,Red_Drop,Red_Conflict}.cfg",
        tiers: &[Tier::Contract],
        bound_by: CASES,
    },
];
