use super::{Axis, Property, Tier};

pub(super) const CRATES: &str = "pg-compat, integration-test";
const ANCHOR: &str = "crates/database/pg-compat/src/bridge/ddl.rs translate_create_table, translate_alter_table, reject_column_check";
const CASES: &str = "tools/integration-test/tests/testo/pg_compat/check_constraints.rs an_unsupported_check_cannot_publish_a_table_or_cascade";

pub(super) const PROPERTIES: &[Property] = &[
    Property {
        family: "PgCheckConstraints",
        name: "unchanged / retained",
        axis: Axis::Lean,
        anchor: ANCHOR,
        model_ref: "PgCheckConstraints.unchanged / PgCheckConstraints.retained",
        tiers: &[Tier::Contract],
        bound_by: CASES,
    },
    Property {
        family: "PgCheckConstraints",
        name: "INV_Check",
        axis: Axis::Tla,
        anchor: ANCHOR,
        model_ref:
            "MC_PgCheckConstraints_{Green,Red_Column,Red_Table,Red_Alter,Red_Create,Red_Leak}.cfg",
        tiers: &[Tier::Contract],
        bound_by: CASES,
    },
];
