use super::{Axis, Property, Tier};

pub(super) const CRATES: &str = "edge";
const ANCHOR: &str = "crates/foundation/edge/src/platform/native.rs Owner::start";
const CASES: &str =
    "crates/foundation/edge/src/tests/spawn.rs a_thread_name_with_nul_is_a_startup_error";

pub(super) const PROPERTIES: &[Property] = &[
    Property {
        family: "EdgeThreadName",
        name: "reject / accept / position",
        axis: Axis::Lean,
        anchor: ANCHOR,
        model_ref: "EdgeThreadName.reject / EdgeThreadName.accept / EdgeThreadName.position",
        tiers: &[Tier::Contract],
        bound_by: CASES,
    },
    Property {
        family: "EdgeThreadName",
        name: "INV_Start",
        axis: Axis::Tla,
        anchor: ANCHOR,
        model_ref: "MC_EdgeThreadName_{Green,Red_Skip,Red_Compat,Red_Reject,Red_Field}.cfg",
        tiers: &[Tier::Contract],
        bound_by: CASES,
    },
];
