use super::{Axis, Property, Tier};

pub(super) const CRATES: &str = "edge";
const ANCHOR: &str = "crates/foundation/edge/src/task.rs Service::stopped, Running::abort";
const CASES: &str =
    "crates/foundation/edge/src/tests/scope.rs service_stop_waits_for_disposal_during_shutdown";

pub(super) const PROPERTIES: &[Property] = &[
    Property {
        family: "ServiceDisposal",
        name: "held / joined / refused",
        axis: Axis::Lean,
        anchor: ANCHOR,
        model_ref: "ServiceDisposal.held / ServiceDisposal.joined / ServiceDisposal.refused",
        tiers: &[Tier::Contract],
        bound_by: CASES,
    },
    Property {
        family: "ServiceDisposal",
        name: "INV_Disposed",
        axis: Axis::Tla,
        anchor: ANCHOR,
        model_ref: "MC_ServiceDisposal_{Green,Red_Timer,Red_Abort,Red_Refusal,Red_Lost}.cfg",
        tiers: &[Tier::Contract],
        bound_by: CASES,
    },
];
