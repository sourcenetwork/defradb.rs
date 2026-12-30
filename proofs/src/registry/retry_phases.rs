use super::{Axis, Property, Tier};

pub(super) const CRATES: &str = "storage";
const ANCHOR: &str = "crates/engine/storage/src/backends/regolith/retry.rs RegolithRetryTxn::finish_attempt_io, run_attempt";
const CASES: &str = "crates/engine/storage/tests/integration/ordered_event_receipt.rs retry_phases_keep_their_callbacks_in_order";

pub(super) const PROPERTIES: &[Property] = &[
    Property {
        family: "Successive retry scopes preserve callback order",
        name: "retained / ordered / grouped",
        axis: Axis::Lean,
        anchor: ANCHOR,
        model_ref: "RetryPhases.retained / RetryPhases.ordered / RetryPhases.grouped",
        tiers: &[Tier::Contract],
        bound_by: CASES,
    },
    Property {
        family: "Successive retry scopes preserve callback order",
        name: "INV_Phases",
        axis: Axis::Tla,
        anchor: ANCHOR,
        model_ref: "MC_RetryPhases_{Green,Red_Replace,Red_Reverse,Red_Bypass,Red_Drop}.cfg",
        tiers: &[Tier::Contract],
        bound_by: CASES,
    },
];
