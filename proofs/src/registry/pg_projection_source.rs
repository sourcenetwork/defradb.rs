use super::{Axis::*, Property, Tier::*};

pub(super) const CRATES: &str = "pg-compat";

const CASES: &str = concat!(
    "tools/integration-test/tests/testo/pg_compat/projection_sources.rs ",
    "aliases_label_values_without_rebinding_the_source, set_operations_preserve_repeated_columns, ",
    "group_by_without_aggregates_describes_the_projection",
);

pub(super) const PROPERTIES: &[Property] = &[
    Property {
        family: "Postgres projection sources",
        name: "INV_Source",
        axis: Tla,
        anchor: concat!(
            "crates/database/pg-compat/src/bridge/dml.rs describe_target, uses_aggregate_path, translate_query; ",
            "crates/database/pg-compat/src/bridge/expr.rs translate_projection, projection_fields, translate_order; ",
            "crates/database/pg-compat/src/handler/query_set_ops.rs translate_set_arm, handle_set_operation; ",
            "crates/database/pg-compat/src/handler/mod.rs translation_error; ",
            "crates/database/pg-compat/src/encode.rs projection_schema, encode_projection",
        ),
        model_ref: "MC_PgProjectionSource_{Green,Red_Label,Red_Oid,Red_Collapse,Red_Header,Red_Qualified,Red_IgnoreAlias,Red_Ambiguous,Red_Repeated,Red_Early,Red_Leak,Red_Group,Red_Set,Red_SetOid,Red_State}.cfg",
        tiers: &[Boundary],
        bound_by: CASES,
    },
    Property {
        family: "Postgres projection sources",
        name: "output_names / labels_do_not_rebind / repeated_source",
        axis: Lean,
        anchor: concat!(
            "crates/database/pg-compat/src/encode.rs projection_schema, encode_projection; ",
            "crates/database/pg-compat/src/bridge/dml.rs describe_target, uses_aggregate_path; ",
            "crates/database/pg-compat/src/handler/query_set_ops.rs translate_set_arm, handle_set_operation",
        ),
        model_ref: "PgProjectionSource (lake build)",
        tiers: &[Boundary],
        bound_by: CASES,
    },
];
