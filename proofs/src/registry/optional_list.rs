use super::{Axis, Property, Tier};

pub(super) const CRATES: &str = "document";
const ANCHOR: &str = "crates/building-blocks/document/src/encoding.rs normal_value_to_json / crates/building-blocks/document/src/document.rs to_map";
const CASES: &str = "crates/building-blocks/document/tests/integration/encoding_tests.rs optional_float_lists_reject_nonfinite_values_like_ordinary_lists / optional_float_lists_preserve_null_empty_and_number_tokens";

pub(super) const PROPERTIES: &[Property] = &[
    Property {
        family: "Optional float arrays",
        name: "present / missing / reject",
        axis: Axis::Lean,
        anchor: ANCHOR,
        model_ref: "OptionalList.present / OptionalList.missing / OptionalList.reject",
        tiers: &[Tier::Contract],
        bound_by: CASES,
    },
    Property {
        family: "Optional float arrays",
        name: "INV_List",
        axis: Axis::Tla,
        anchor: ANCHOR,
        model_ref: "MC_OptionalList_{Green,Red_Null,Red_Empty,Red_Widen,Red_Reject}.cfg",
        tiers: &[Tier::Contract],
        bound_by: CASES,
    },
];
