use super::{Axis, Property, Tier};

pub(super) const CRATES: &str = "edge";
const ANCHOR: &str = "crates/foundation/edge/src/platform/native.rs Rt::drive_erased";
const CASES: &str = "crates/foundation/edge/src/tests/block_on.rs block_on_uses_and_restores_the_owned_compat_context";

pub(super) const PROPERTIES: &[Property] = &[
    Property {
        family: "CompatContext",
        name: "owned / restored / nested",
        axis: Axis::Lean,
        anchor: ANCHOR,
        model_ref: "CompatContext.owned / CompatContext.restored / CompatContext.nested",
        tiers: &[Tier::Contract],
        bound_by: CASES,
    },
    Property {
        family: "CompatContext",
        name: "INV_Context",
        axis: Axis::Tla,
        anchor: ANCHOR,
        model_ref: "MC_CompatContext_{Green,Red_Inherit,Red_Worker,Red_Leak,Red_Panic}.cfg",
        tiers: &[Tier::Contract],
        bound_by: CASES,
    },
];
