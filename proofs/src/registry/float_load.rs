use super::{Axis, Property, Tier};

pub(super) const CRATES: &str = "document";
const ANCHOR: &str = "crates/building-blocks/document/src/encoding.rs try_retype_float32 / try_retype_stored_value / crates/building-blocks/document/src/document.rs set_from / stored_field / load / from_cbor";
const CASES: &str = "crates/building-blocks/document/tests/integration/float32_tests.rs from_cbor_rejects_finite_overflow_only_under_float32 / from_cbor_narrows_widened_float32_extremes_exactly / load_preserves_the_entire_wide_value_on_float32_overflow / set_refuses_float32_overflow_without_replacing_the_previous_value";

pub(super) const PROPERTIES: &[Property] = &[
    Property {
        family: "Finite Float32 document fields",
        name: "allFit / preserved / afterNull",
        axis: Axis::Lean,
        anchor: ANCHOR,
        model_ref: "FloatLoad.allFit / FloatLoad.preserved / FloatLoad.afterNull",
        tiers: &[Tier::Contract],
        bound_by: CASES,
    },
    Property {
        family: "Finite Float32 document fields",
        name: "INV_Field",
        axis: Axis::Tla,
        anchor: ANCHOR,
        model_ref: "MC_FloatLoad_{Green,Red_First,Red_Negative,Red_Partial,Red_Wide,Red_Edge}.cfg",
        tiers: &[Tier::Contract],
        bound_by: CASES,
    },
];
