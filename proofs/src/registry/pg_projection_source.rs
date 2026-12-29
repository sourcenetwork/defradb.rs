use super::{Axis::*, Property, Tier::*};

pub(super) const CRATES: &str = "pg-compat";

const CASES: &str = "tools/integration-test/tests/testo/pg_compat/projection_sources.rs aliases_label_values_without_rebinding_the_source";

pub(super) const PROPERTIES: &[Property] = &[
    Property {
        family: "Postgres projection sources",
        name: "INV_Source",
        axis: Tla,
        anchor:
            "crates/database/pg-compat/src/bridge/dml.rs describe_target, translate_query; crates/database/pg-compat/src/bridge/expr.rs translate_projection, projection_fields, translate_order",
        model_ref: "MC_PgProjectionSource_{Green,Red_Label,Red_Oid,Red_Collapse,Red_Header,Red_Qualified,Red_IgnoreAlias,Red_Ambiguous,Red_Repeated,Red_Early,Red_Leak}.cfg",
        tiers: &[Boundary],
        bound_by: CASES,
    },
    Property {
        family: "Postgres projection sources",
        name: "output_names / labels_do_not_rebind / repeated_source",
        axis: Lean,
        anchor: "crates/database/pg-compat/src/encode.rs projection_schema, encode_projection",
        model_ref: "PgProjectionSource (lake build)",
        tiers: &[Boundary],
        bound_by: CASES,
    },
];
