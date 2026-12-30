use super::{Axis, Property, Tier};

pub(super) const CRATES: &str = "schema";
const ANCHOR: &str =
    "crates/foundation/schema/src/field_kind.rs FieldKind::deserialize / from_numeric_kind";
const CASES: &str = "crates/foundation/schema/tests/integration/field_kind_tests.rs known_numeric_field_kinds_roundtrip_without_aliasing / unknown_numeric_field_kinds_cannot_become_none";

pub(super) const PROPERTIES: &[Property] = &[
    Property {
        family: "Numeric schema field kinds",
        name: "exactTag / refused / zero",
        axis: Axis::Lean,
        anchor: ANCHOR,
        model_ref: "FieldCode.exactTag / FieldCode.refused / FieldCode.zero",
        tiers: &[Tier::Contract],
        bound_by: CASES,
    },
    Property {
        family: "Numeric schema field kinds",
        name: "INV_Tag",
        axis: Axis::Tla,
        anchor: ANCHOR,
        model_ref: "MC_FieldCode_{Green,Red_Wrap,Red_Gap,Red_Zero,Red_Fallback}.cfg",
        tiers: &[Tier::Contract],
        bound_by: CASES,
    },
];
