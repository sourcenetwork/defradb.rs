use super::{Axis, Property, Tier};

pub(super) const CRATES: &str = "pg-compat, integration-test";
const ANCHOR: &str = "crates/database/pg-compat/src/bridge/ddl.rs translate_create_table, translate_alter_table, reject_generated_column";
const CASES: &str = "tools/integration-test/tests/testo/pg_compat/generated_columns.rs generated_columns_cannot_become_ordinary_fields";

pub(super) const PROPERTIES: &[Property] = &[
    Property {
        family: "PgGeneratedColumns",
        name: "blocked / plain",
        axis: Axis::Lean,
        anchor: ANCHOR,
        model_ref: "PgGeneratedColumns.blocked / PgGeneratedColumns.plain",
        tiers: &[Tier::Contract],
        bound_by: CASES,
    },
    Property {
        family: "PgGeneratedColumns",
        name: "INV_Generation",
        axis: Axis::Tla,
        anchor: ANCHOR,
        model_ref: "MC_PgGeneratedColumns_{Green,Red_Always,Red_Default,Red_Computed,Red_Alter,Red_Key,Red_Plain}.cfg",
        tiers: &[Tier::Contract],
        bound_by: CASES,
    },
];
