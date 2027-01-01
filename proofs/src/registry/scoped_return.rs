use super::{Axis, Property, Tier};

pub(super) const CRATES: &str = "storage";
const ANCHOR: &str = "crates/engine/storage/src/backends/regolith/retry.rs RegolithRetryTxn::finish_attempt_io, run_attempt";
const CASES: &str = "crates/engine/storage/src/backends/regolith/retry.rs scoped_io_return_aborts_with_a_retained_iterator_and_commits_after_drop";

pub(super) const PROPERTIES: &[Property] = &[
    Property {
        family: "ScopedReturn",
        name: "retained / foreignHandle / returned",
        axis: Axis::Lean,
        anchor: ANCHOR,
        model_ref: "ScopedReturn.retained / ScopedReturn.foreignHandle / ScopedReturn.returned",
        tiers: &[Tier::Contract],
        bound_by: CASES,
    },
    Property {
        family: "ScopedReturn",
        name: "INV_Return",
        axis: Axis::Tla,
        anchor: ANCHOR,
        model_ref: "MC_ScopedReturn_{Green,Red_Mask,Red_Standin,Red_Twice,Red_Sync,Red_Async}.cfg",
        tiers: &[Tier::Contract],
        bound_by: CASES,
    },
];
