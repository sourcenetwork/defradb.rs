use super::{Axis, Property, Tier};

pub(super) const CRATES: &str = "pg-compat, integration-test";
const ANCHOR: &str = "crates/database/pg-compat/src/handler/execute.rs translate_sql, execute_sql; crates/database/pg-compat/src/bridge/dml.rs describe_target; crates/database/pg-compat/src/handler/protocol.rs build_field_infos_for_describe; crates/database/pg-compat/src/handler/mod.rs session_collections, require_collection";
const CASES: &str = "tools/integration-test/tests/testo/pg_compat/missing_relation.rs absent_tables_fail_before_an_ordinary_request; crates/database/pg-compat/tests/wire.rs failed_write_schema_lookup_cannot_dispatch_an_untyped_mutation";

pub(super) const PROPERTIES: &[Property] = &[
    Property {
        family: "PgProjectionLookup",
        name: "absent / failed / known",
        axis: Axis::Lean,
        anchor: ANCHOR,
        model_ref: "PgProjectionLookup.absent / PgProjectionLookup.failed / PgProjectionLookup.known",
        tiers: &[Tier::Contract],
        bound_by: CASES,
    },
    Property {
        family: "PgProjectionLookup",
        name: "INV_Binding",
        axis: Axis::Tla,
        anchor: ANCHOR,
        model_ref: "MC_PgProjectionLookup_{Green,Red_Select,Red_Distinct,Red_Describe,Red_Broken,Red_Empty,Red_Literal,Red_Late,Red_NoData}.cfg",
        tiers: &[Tier::Contract],
        bound_by: CASES,
    },
];
