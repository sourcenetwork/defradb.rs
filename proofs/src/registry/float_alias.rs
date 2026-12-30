use super::{Axis, Property, Tier};

pub(super) const CRATES: &str = "schema";
const ANCHOR: &str = "crates/foundation/schema/src/field_kind.rs parse_string_kind";
const CASES: &str = "crates/foundation/schema/tests/integration/field_kind_tests.rs required_float_alias_is_a_scalar_in_field_metadata";

pub(super) const PROPERTIES: &[Property] = &[
    Property {
        family: "Required float metadata",
        name: "alias / requiredScalar / named",
        axis: Axis::Lean,
        anchor: ANCHOR,
        model_ref: "FloatAlias.alias / FloatAlias.requiredScalar / FloatAlias.named",
        tiers: &[Tier::Contract],
        bound_by: CASES,
    },
    Property {
        family: "Required float metadata",
        name: "INV_Alias",
        axis: Axis::Tla,
        anchor: ANCHOR,
        model_ref: "MC_FloatAlias_{Green,Red_Miss,Red_Nullable,Red_Narrow,Red_Prefix}.cfg",
        tiers: &[Tier::Contract],
        bound_by: CASES,
    },
];
