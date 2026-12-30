use super::{Axis, Property, Tier};

pub(super) const CRATES: &str = "crdt";
const ANCHOR: &str = "crates/building-blocks/crdt/src/field/lww/projection.rs project, array";
const CASES: &str = "crates/building-blocks/crdt/tests/integration/field_contract.rs lww_rejects_wide_finite_numbers_that_round_to_infinity, lww_preserves_float32_endpoints_and_existing_infinity";

pub(super) const PROPERTIES: &[Property] = &[
    Property {
        family: "RegisterFloat",
        name: "refuse / unchanged",
        axis: Axis::Lean,
        anchor: ANCHOR,
        model_ref: "RegisterFloat.refuse / RegisterFloat.unchanged",
        tiers: &[Tier::Contract],
        bound_by: CASES,
    },
    Property {
        family: "RegisterFloat",
        name: "INV_Vote",
        axis: Axis::Tla,
        anchor: ANCHOR,
        model_ref: "MC_RegisterFloat_{Green,Red_Scalar,Red_Array,Red_Nullable,Red_Wide,Red_Endpoint,Red_Existing}.cfg",
        tiers: &[Tier::Contract],
        bound_by: CASES,
    },
];
