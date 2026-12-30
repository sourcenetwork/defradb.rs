use super::{Axis, Property, Tier};

pub(super) const CRATES: &str = "pg-compat";
const ANCHOR: &str = "crates/database/pg-compat/src/bridge/dml.rs translate_delete";
const CASES: &str =
    "crates/database/pg-compat/src/bridge/tests.rs delete_only_is_not_a_table_name_unless_quoted";

pub(super) const PROPERTIES: &[Property] = &[
    Property {
        family: "PgDeleteOnly",
        name: "modifier / literal / ordinary",
        axis: Axis::Lean,
        anchor: ANCHOR,
        model_ref: "PgDeleteOnly.modifier / PgDeleteOnly.literal / PgDeleteOnly.ordinary",
        tiers: &[Tier::Contract],
        bound_by: CASES,
    },
    Property {
        family: "PgDeleteOnly",
        name: "INV_DeleteTarget",
        axis: Axis::Tla,
        anchor: ANCHOR,
        model_ref: "MC_PgDeleteOnly_{Green,Red_Route,Red_Case,Red_Quote,Red_Alias,Red_Filter}.cfg",
        tiers: &[Tier::Contract],
        bound_by: CASES,
    },
];
