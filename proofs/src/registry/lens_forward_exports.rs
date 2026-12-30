use super::{Axis, Property, Tier};

pub(super) const CRATES: &str = "lens";
const ANCHOR: &str = "crates/foundation/lens/src/wasm.rs compile_modules, validate_forward_exports, add, add_with_id";
const CASES: &str =
    "crates/foundation/lens/src/wasm/tests.rs registration_checks_the_selected_forward_exports";

pub(super) const PROPERTIES: &[Property] = &[
    Property {
        family: "LensForwardExports",
        name: "forward / inverted / pipeline",
        axis: Axis::Lean,
        anchor: ANCHOR,
        model_ref: "LensForwardExports.forward / LensForwardExports.inverted / LensForwardExports.pipeline",
        tiers: &[Tier::Contract],
        bound_by: CASES,
    },
    Property {
        family: "LensForwardExports",
        name: "INV_Exports",
        axis: Axis::Tla,
        anchor: ANCHOR,
        model_ref: "MC_LensForwardExports_{Green,Red_Missing,Red_Kind,Red_Signature,Red_Memory,Red_Direction,Red_Extra,Red_Named,Red_Partial}.cfg",
        tiers: &[Tier::Contract],
        bound_by: CASES,
    },
];
