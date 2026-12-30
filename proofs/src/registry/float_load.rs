use super::{Axis, Property, Tier};

pub(super) const CRATES: &str = "document";
const ANCHOR: &str = "crates/building-blocks/document/src/encoding.rs try_retype_float32 / try_retype_stored_value / crates/building-blocks/document/src/document.rs set_from / stored_field / load / from_cbor";
const CASES: &str = "crates/building-blocks/document/tests/integration/float32_tests.rs from_cbor_rejects_finite_overflow_only_under_float32 / from_cbor_narrows_widened_float32_extremes_exactly / load_preserves_the_entire_wide_value_on_float32_overflow / set_refuses_float32_overflow_without_replacing_the_previous_value / json_float32_range_depends_on_the_whole_array / wrapped_float32_values_preserve_nulls_and_narrow_present_numbers / existing_non_finite_numbers_are_not_float32_overflow";

pub(super) const PROPERTIES: &[Property] = &[
    Property {
        family: "Finite Float32 document fields",
        name: "shape / allFit / passThrough / refused / preserved / afterNull / nonfinite",
        axis: Axis::Lean,
        anchor: ANCHOR,
        model_ref: "FloatLoad.shape / FloatLoad.allFit / FloatLoad.passThrough / FloatLoad.refused / FloatLoad.preserved / FloatLoad.afterNull / FloatLoad.nonfinite",
        tiers: &[Tier::Contract],
        bound_by: CASES,
    },
    Property {
        family: "Finite Float32 document fields",
        name: "INV_Field",
        axis: Axis::Tla,
        anchor: ANCHOR,
        model_ref: "MC_FloatLoad_{Green,Red_First,Red_Negative,Red_Partial,Red_Wide,Red_Edge,Red_Shape,Red_Nonfinite}.cfg",
        tiers: &[Tier::Contract],
        bound_by: CASES,
    },
];
