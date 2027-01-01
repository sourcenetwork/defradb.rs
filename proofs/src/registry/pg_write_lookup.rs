use super::{Axis, Property, Tier};

pub(super) const CRATES: &str = "pg-compat";
const ANCHOR: &str = "crates/database/pg-compat/src/handler/execute.rs translate_sql, field_types_for; crates/database/pg-compat/src/handler/mod.rs require_collection, session_collections; crates/database/pg-compat/src/handler/query_set_ops.rs translate_set_arm, handle_set_operation";
const CASES: &str = "crates/database/pg-compat/tests/wire.rs failed_write_schema_lookup_cannot_dispatch_an_untyped_mutation / translation_and_results_use_the_transaction_schema";

pub(super) const PROPERTIES: &[Property] = &[
    Property {
        family: "PgWriteLookup",
        name: "ready / diagnostics",
        axis: Axis::Lean,
        anchor: ANCHOR,
        model_ref: "PgWriteLookup.ready / PgWriteLookup.diagnostics",
        tiers: &[Tier::Contract],
        bound_by: CASES,
    },
    Property {
        family: "PgWriteLookup",
        name: "INV_Lookup",
        axis: Axis::Tla,
        anchor: ANCHOR,
        model_ref: "MC_PgWriteLookup_{Green,Red_Insert,Red_Update,Red_Delete,Red_Filter,Red_Set,Red_Lookup,Red_Bare,Red_Mask,Red_Late}.cfg",
        tiers: &[Tier::Contract],
        bound_by: CASES,
    },
];
