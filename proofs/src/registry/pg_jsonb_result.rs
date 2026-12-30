use super::{Axis::*, Property, Tier::*};

pub(super) const CRATES: &str = "pg-compat";

const CASES: &str = concat!(
    "tools/integration-test/tests/testo/pg_compat/jsonb.rs jsonb_results_preserve_types; ",
    "crates/database/pg-compat/src/encode/tests.rs jsonb_cells_round_trip",
);

pub(super) const PROPERTIES: &[Property] = &[
    Property {
        family: "Postgres JSONB results",
        name: "INV_Json / INV_Null / INV_Native",
        axis: Tla,
        anchor: "crates/database/pg-compat/src/encode.rs encode_value",
        model_ref: "MC_PgJsonbResult_{Green,Red_Missing,Red_Null,Red_Text,Red_Bool,Red_String,Red_Boolean,Red_Escape,Red_Number,Red_Array,Red_Object}.cfg",
        tiers: &[Boundary],
        bound_by: CASES,
    },
    Property {
        family: "Postgres JSONB results",
        name: "round_trip / sql_null / native / wrong_codec",
        axis: Lean,
        anchor: "crates/database/pg-compat/src/encode.rs encode_value",
        model_ref: "PgJsonbResult (lake build)",
        tiers: &[Boundary],
        bound_by: CASES,
    },
];
