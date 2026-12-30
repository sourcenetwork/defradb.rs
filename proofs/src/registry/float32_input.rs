use super::{Axis::*, Property, Tier::*};

pub(super) const CRATES: &str = "query";

const WITNESS: &str = "tools/integration-test/tests/testo/mutation/float32_overflow.rs overflowing_float32_inputs_leave_no_writes / float32_overflow_names_the_first_element_zero";

pub(super) const PROPERTIES: &[Property] = &[
    Property {
        family: "Float32 mutation input",
        name: "INV_Write",
        axis: Tla,
        anchor: "crates/engine/query/src/plan/mutation/create_conversions.rs checked_float32, json_array_to_normal_value_with_kind",
        model_ref: "Float32Input.tla; MC_Float32Input_{Green,Red_*}.cfg",
        tiers: &[Boundary],
        bound_by: WITNESS,
    },
    Property {
        family: "Float32 mutation input",
        name: "rejects / nullable_ok",
        axis: Lean,
        anchor: "crates/engine/query/src/plan/mutation/create_conversions.rs checked_float32, json_array_to_normal_value_with_kind",
        model_ref: "Float32Input (lake build)",
        tiers: &[Boundary],
        bound_by: WITNESS,
    },
];
