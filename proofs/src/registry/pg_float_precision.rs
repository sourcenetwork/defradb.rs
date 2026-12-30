use super::{Axis, Property, Tier};

pub(super) const CRATES: &str = "pg-compat, integration-test";
const ANCHOR: &str = "crates/database/pg-compat/src/bridge/ddl.rs translate_create_table, column_to_sdl_field, sql_type_to_defra";
const CASES: &str = "tools/integration-test/tests/testo/pg_compat/float_precision.rs float_precision_selects_the_stored_and_described_type; crates/database/pg-compat/src/bridge/tests.rs float_precision_is_checked_before_emitting_sdl";

pub(super) const PROPERTIES: &[Property] = &[
    Property {
        family: "PgFloatPrecision",
        name: "narrow / wide / reject",
        axis: Axis::Lean,
        anchor: ANCHOR,
        model_ref: "PgFloatPrecision.narrow / PgFloatPrecision.wide / PgFloatPrecision.reject",
        tiers: &[Tier::Contract],
        bound_by: CASES,
    },
    Property {
        family: "PgFloatPrecision",
        name: "INV_Precision",
        axis: Axis::Tla,
        anchor: ANCHOR,
        model_ref: "MC_PgFloatPrecision_{Green,Red_Accept,Red_Low,Red_High,Red_Bare,Red_Real,Red_Float4,Red_Oid,Red_Store}.cfg",
        tiers: &[Tier::Contract],
        bound_by: CASES,
    },
];
