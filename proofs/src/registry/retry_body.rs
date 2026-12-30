use super::{Axis, Property, Tier};

pub(super) const CRATES: &str = "storage";
const ANCHOR: &str = "crates/engine/storage/src/backends/regolith/retry.rs run_attempt";
const CASES: &str = "crates/engine/storage/tests/integration/ordered_event_receipt.rs retry_body_errors_run_only_abort_work";

pub(super) const PROPERTIES: &[Property] = &[
    Property {
        family: "Retry body errors discharge registered abort work",
        name: "rejected / accepted",
        axis: Axis::Lean,
        anchor: ANCHOR,
        model_ref: "RetryBody.rejected / RetryBody.accepted",
        tiers: &[Tier::Contract],
        bound_by: CASES,
    },
    Property {
        family: "Retry body errors discharge registered abort work",
        name: "INV_Body",
        axis: Axis::Tla,
        anchor: ANCHOR,
        model_ref: "MC_RetryBody_{Green,Red_Lost,Red_Double,Red_Check,Red_Cause,Red_Write}.cfg",
        tiers: &[Tier::Contract],
        bound_by: CASES,
    },
];
