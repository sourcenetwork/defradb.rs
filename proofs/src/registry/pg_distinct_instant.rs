use super::{Axis, Property, Tier};

pub(super) const CRATES: &str = "pg-compat, integration-test";
const ANCHOR: &str =
    "crates/database/pg-compat/src/handler/query_distinct.rs handle_distinct, distinct_rows; crates/database/pg-compat/src/encode.rs resolve_fields, encode_rows";
const CASES: &str = "tools/integration-test/tests/testo/pg_compat/distinct_instant.rs distinct_uses_instants_only_for_timestamp_columns; crates/database/pg-compat/src/handler/query_distinct.rs distinct_preserves_the_representative_and_rejects_invalid_timestamps";

pub(super) const PROPERTIES: &[Property] = &[
    Property {
        family: "PgDistinctInstant",
        name: "shifted / later / tuple",
        axis: Axis::Lean,
        anchor: ANCHOR,
        model_ref: "PgDistinctInstant.shifted / PgDistinctInstant.later / PgDistinctInstant.tuple",
        tiers: &[Tier::Contract],
        bound_by: CASES,
    },
    Property {
        family: "PgDistinctInstant",
        name: "INV_Distinct",
        axis: Axis::Tla,
        anchor: ANCHOR,
        model_ref: "MC_PgDistinctInstant_{Green,Red_Raw,Red_Truncate,Red_Absent,Red_Nulls,Red_Identity,Red_Coerce,Red_Drop,Red_Rewrite}.cfg",
        tiers: &[Tier::Contract],
        bound_by: CASES,
    },
];
