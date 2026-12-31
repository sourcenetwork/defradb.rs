use super::{Axis, Property, Tier};

pub(super) const CRATES: &str = "pg-compat, integration-test";
const ANCHOR: &str = "crates/database/pg-compat/src/bridge/ddl.rs translate_create_table";
const CASES: &str = "tools/integration-test/tests/testo/pg_compat/timestamp_precision.rs explicit_timestamp_precision_cannot_be_discarded";

pub(super) const PROPERTIES: &[Property] = &[
    Property {
        family: "PgTimestampPrecision",
        name: "refuse / plain",
        axis: Axis::Lean,
        anchor: ANCHOR,
        model_ref: "PgTimestampPrecision.refuse / PgTimestampPrecision.plain",
        tiers: &[Tier::Contract],
        bound_by: CASES,
    },
    Property {
        family: "PgTimestampPrecision",
        name: "INV_Timestamp",
        axis: Axis::Tla,
        anchor: ANCHOR,
        model_ref: "MC_PgTimestampPrecision_{Green,Red_Plain,Red_With,Red_Without,Red_Alias,Red_Zero,Red_First,Red_Leak,Red_PlainColumn}.cfg",
        tiers: &[Tier::Contract],
        bound_by: CASES,
    },
];
