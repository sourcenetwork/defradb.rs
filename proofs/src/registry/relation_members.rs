use super::{Axis, Property, Tier};

pub(super) const CRATES: &str = "schema";
const ANCHOR: &str = "crates/foundation/schema/src/field_kind.rs FieldKind::deserialize";
const CASES: &str = "crates/foundation/schema/tests/integration/field_kind_tests.rs mistyped_relation_members_are_not_omitted / relation_members_keep_their_identifiers_and_cardinality";

pub(super) const PROPERTIES: &[Property] = &[
    Property {
        family: "JSON relation kind member types",
        name: "collection / allChecked / singular",
        axis: Axis::Lean,
        anchor: ANCHOR,
        model_ref:
            "RelationMembers.collection / RelationMembers.allChecked / RelationMembers.singular",
        tiers: &[Tier::Contract],
        bound_by: CASES,
    },
    Property {
        family: "JSON relation kind member types",
        name: "INV_Members",
        axis: Axis::Tla,
        anchor: ANCHOR,
        model_ref: "MC_RelationMembers_{Green,Red_Collection,Red_Relative,Red_Name,Red_Array}.cfg",
        tiers: &[Tier::Contract],
        bound_by: CASES,
    },
];
