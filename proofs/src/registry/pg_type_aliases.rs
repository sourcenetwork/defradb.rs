use super::{Axis, Property, Tier};

pub(super) const CRATES: &str = "pg-compat";
const ANCHOR: &str =
    "crates/database/pg-compat/src/bridge/ddl.rs sql_type_to_defra, column_to_sdl_field";
const CASES: &str = "tools/integration-test/tests/testo/pg_compat/type_aliases.rs short_column_types_match_their_long_forms";

pub(super) const PROPERTIES: &[Property] = &[
    Property {
        family: "PgTypeAliases",
        name: "booleans / integers / text",
        axis: Axis::Lean,
        anchor: ANCHOR,
        model_ref: "PgTypeAliases.booleans / PgTypeAliases.integers / PgTypeAliases.text",
        tiers: &[Tier::Contract],
        bound_by: CASES,
    },
    Property {
        family: "PgTypeAliases",
        name: "INV_FieldKind",
        axis: Axis::Tla,
        anchor: ANCHOR,
        model_ref: "MC_PgTypeAliases_{Green,Red_Bool,Red_Int2,Red_Text,Red_Rename}.cfg",
        tiers: &[Tier::Contract],
        bound_by: CASES,
    },
];
