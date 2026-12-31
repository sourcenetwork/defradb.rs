use super::{Axis, Property, Tier};

pub(super) const CRATES: &str = "pg-compat, integration-test";
const ANCHOR: &str = "crates/database/pg-compat/src/bridge/ddl.rs translate_create_table";
const CASES: &str = "tools/integration-test/tests/testo/pg_compat/create_table.rs create_table_as_never_creates_an_empty_substitute";

pub(super) const PROPERTIES: &[Property] = &[
    Property {
        family: "PgCreateTableSource",
        name: "denied / created",
        axis: Axis::Lean,
        anchor: ANCHOR,
        model_ref: "PgCreateTableSource.denied / PgCreateTableSource.created",
        tiers: &[Tier::Contract],
        bound_by: CASES,
    },
    Property {
        family: "PgCreateTableSource",
        name: "INV_Source",
        axis: Axis::Tla,
        anchor: ANCHOR,
        model_ref: "MC_PgCreateTableSource_{Green,Red_Discard,Red_Columns,Red_Plain}.cfg",
        tiers: &[Tier::Contract],
        bound_by: CASES,
    },
];
