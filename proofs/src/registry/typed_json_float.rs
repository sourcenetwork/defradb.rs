use super::{Axis, Property, Tier};

pub(super) const CRATES: &str = "document";
const ANCHOR: &str = "crates/building-blocks/document/src/encoding.rs json_to_normal_value_for_kind, json_to_normal_value_for_array_kind, json_float32";
const CASES: &str = "crates/building-blocks/document/tests/integration/encoding_tests.rs typed_float32_json_refuses_overflow_without_losing_list_elements, typed_float32_json_keeps_boundary_values_and_nulls";

pub(super) const PROPERTIES: &[Property] = &[
    Property {
        family: "TypedJsonFloat",
        name: "rejectList / keepNull",
        axis: Axis::Lean,
        anchor: ANCHOR,
        model_ref: "TypedJsonFloat.rejectList / TypedJsonFloat.keepNull",
        tiers: &[Tier::Contract],
        bound_by: CASES,
    },
    Property {
        family: "TypedJsonFloat",
        name: "INV_Field",
        axis: Axis::Tla,
        anchor: ANCHOR,
        model_ref: "MC_TypedJsonFloat_{Green,Red_Scalar,Red_Array,Red_Null,Red_Wide,Red_Boundary,Red_Compact}.cfg",
        tiers: &[Tier::Contract],
        bound_by: CASES,
    },
];
