use super::{Axis, Property, Tier};

pub(super) const CRATES: &str = "pg-compat";
const ANCHOR: &str =
    "crates/database/pg-compat/src/bridge/expr.rs eval_const_expr, translate_synthetic_query";
const CASES: &str = "tools/integration-test/tests/testo/pg_compat/constant_null.rs null_and_empty_text_are_distinct_cells";

pub(super) const PROPERTIES: &[Property] = &[
    Property {
        family: "PgSyntheticNull",
        name: "missing / empty / present",
        axis: Axis::Lean,
        anchor: ANCHOR,
        model_ref: "PgSyntheticNull.missing / PgSyntheticNull.empty / PgSyntheticNull.present",
        tiers: &[Tier::Contract],
        bound_by: CASES,
    },
    Property {
        family: "PgSyntheticNull",
        name: "INV_CellValue",
        axis: Axis::Tla,
        anchor: ANCHOR,
        model_ref: "MC_PgSyntheticNull_{Green,Red_Null,Red_Cast,Red_Empty,Red_Text,Red_Swap}.cfg",
        tiers: &[Tier::Contract],
        bound_by: CASES,
    },
];
