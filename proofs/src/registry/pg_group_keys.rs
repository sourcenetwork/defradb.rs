use super::{Axis::*, Property, Tier::*};

pub(super) const CRATES: &str = "pg-compat";

const ANCHOR: &str =
    "crates/database/pg-compat/src/handler/query_aggregate.rs encode_grouped_response";
const WITNESS: &str = "tools/integration-test/tests/testo/pg_compat/group_keys.rs group_keys_preserve_types_and_values";

pub(super) const PROPERTIES: &[Property] = &[
    Property {
        family: "Postgres single-table group keys",
        name: "INV_SchemaType / INV_KeyValues / INV_OutputName",
        axis: Tla,
        anchor: ANCHOR,
        model_ref: "PgGroupKeys.tla; MC_PgGroupKeys_{Green,Red_Text,Red_Infer,Red_Integer,Red_Live,Red_IgnoreAlias,Red_ReadAlias}.cfg",
        tiers: &[Boundary],
        bound_by: WITNESS,
    },
    Property {
        family: "Postgres single-table group keys",
        name: "schema_label / keys_round_trip / alias_preserves_source",
        axis: Lean,
        anchor: ANCHOR,
        model_ref: "PgGroupKeys (lake build)",
        tiers: &[Boundary],
        bound_by: WITNESS,
    },
];
