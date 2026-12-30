use super::{Axis, Property, Tier};

pub(super) const CRATES: &str = "storage";
const ANCHOR: &str = "crates/engine/storage/src/stores/retry_info.rs RetrySchedule::new, RetryInfo::bounded_by, RetryInfo::bounded_at";
const CASES: &str = "crates/engine/storage/src/stores/retry_info.rs a_valid_earlier_retry_survives_a_short_final_rung";

pub(super) const PROPERTIES: &[Property] = &[
    Property {
        family: "RetryHorizon",
        name: "covers / retained / stale",
        axis: Axis::Lean,
        anchor: ANCHOR,
        model_ref: "RetryHorizon.covers / RetryHorizon.retained / RetryHorizon.stale",
        tiers: &[Tier::Contract],
        bound_by: CASES,
    },
    Property {
        family: "RetryHorizon",
        name: "INV_Horizon",
        axis: Axis::Tla,
        anchor: ANCHOR,
        model_ref: "MC_RetryHorizon_{Green,Red_Last,Red_Edge,Red_Hint,Red_Repeat}.cfg",
        tiers: &[Tier::Contract],
        bound_by: CASES,
    },
];
