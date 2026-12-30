use super::{Axis, Property, Tier};

pub(super) const CRATES: &str = "pg-compat, integration-test";
const ANCHOR: &str = "crates/database/pg-compat/src/bridge/ddl.rs translate_create_table";
const CASES: &str = "tools/integration-test/tests/testo/pg_compat/table_route.rs table_names_must_not_select_introspection; crates/database/pg-compat/tests/wire.rs introspection_tables_never_reach_the_schema_manager";

pub(super) const PROPERTIES: &[Property] = &[
    Property {
        family: "PgTableRoute",
        name: "readable / intact",
        axis: Axis::Lean,
        anchor: ANCHOR,
        model_ref: "PgTableRoute.readable / PgTableRoute.intact",
        tiers: &[Tier::Contract],
        bound_by: CASES,
    },
    Property {
        family: "PgTableRoute",
        name: "INV_Route",
        axis: Axis::Tla,
        anchor: ANCHOR,
        model_ref: "MC_PgTableRoute_{Green,Red_Schema,Red_Type,Red_Typename,Red_Quoted,Red_Qualified,Red_Prefix,Red_Keys}.cfg",
        tiers: &[Tier::Contract],
        bound_by: CASES,
    },
];
