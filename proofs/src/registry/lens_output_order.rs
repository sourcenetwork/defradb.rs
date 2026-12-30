use super::{Axis, Property, Tier};

pub(super) const CRATES: &str = "lens";
const ANCHOR: &str = "crates/foundation/lens/src/engine/call/stream.rs start, finish, poll_next";
const CASES: &str =
    "crates/foundation/lens/src/wasm/tests.rs completed_outputs_precede_the_terminal_stage_error";

pub(super) const PROPERTIES: &[Property] = &[
    Property {
        family: "LensOutputOrder",
        name: "first / empty",
        axis: Axis::Lean,
        anchor: ANCHOR,
        model_ref: "LensOutputOrder.first / LensOutputOrder.empty",
        tiers: &[Tier::Contract],
        bound_by: CASES,
    },
    Property {
        family: "LensOutputOrder",
        name: "INV_Order",
        axis: Axis::Tla,
        anchor: ANCHOR,
        model_ref: "MC_LensOutputOrder_{Green,Red_Early,Red_Drop,Red_Hold,Red_Omit,Red_Repeat}.cfg",
        tiers: &[Tier::Contract],
        bound_by: CASES,
    },
];
