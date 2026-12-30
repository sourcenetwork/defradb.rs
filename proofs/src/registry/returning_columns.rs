use super::{Axis, Property, Tier};

pub(super) const CRATES: &str = "pg-compat, integration-test";
const PLAN: &str = "crates/database/pg-compat/src/handler/mod.rs validate_returning, returning_collection; crates/database/pg-compat/src/handler/protocol.rs build_field_infos_for_describe; crates/database/pg-compat/src/bridge/dml.rs translate_returning";
const CASE: &str = "tools/integration-test/tests/testo/pg_compat.rs returning_binds_every_column_before_writing; crates/database/pg-compat/tests/wire.rs unknown_returning_columns_never_reach_the_executor";

pub(super) const PROPERTIES: &[Property] = &[
    Property {
        family: "Bind every returning column before dispatch",
        name: "Bind every returning column before dispatch",
        axis: Axis::Lean,
        anchor: PLAN,
        model_ref: "ReturningColumns.rejected / admitted",
        tiers: &[Tier::Contract],
        bound_by: CASE,
    },
    Property {
        family: "Bind every returning column before dispatch",
        name: "INV_Binding",
        axis: Axis::Tla,
        anchor: PLAN,
        model_ref: "MC_ReturningColumns_{Green,Red_First,Red_System,Red_Split,Red_Upsert,Red_Describe,Red_Syntax,Red_Late}.cfg",
        tiers: &[Tier::Contract],
        bound_by: CASE,
    },
];
