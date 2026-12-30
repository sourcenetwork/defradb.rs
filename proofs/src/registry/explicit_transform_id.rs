use super::{Axis, Property, Tier};

pub(super) const CRATES: &str = "lens";
const ANCHOR: &str = concat!(
    "crates/foundation/lens/src/store.rs add_with_id, list, remove; ",
    "crates/foundation/lens/src/wasm.rs add_with_id, list, remove",
);
const CASES: &str =
    "crates/foundation/lens/src/wasm/tests.rs an_explicit_id_keeps_its_first_modules_until_removed";

pub(super) const PROPERTIES: &[Property] = &[
    Property {
        family: "ExplicitTransformId",
        name: "retained / reused",
        axis: Axis::Lean,
        anchor: ANCHOR,
        model_ref: "ExplicitTransformId.retained / ExplicitTransformId.reused",
        tiers: &[Tier::Contract],
        bound_by: CASES,
    },
    Property {
        family: "ExplicitTransformId",
        name: "INV_Reuse",
        axis: Axis::Tla,
        anchor: ANCHOR,
        model_ref:
            "MC_ExplicitTransformId_{Green,Red_Memory,Red_Wasm,Red_Reject,Red_Keep,Red_Stale}.cfg",
        tiers: &[Tier::Contract],
        bound_by: CASES,
    },
];
