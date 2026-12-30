use super::{Axis, Property, Tier};

pub(super) const CRATES: &str = "pg-compat, integration-test";
const ANCHOR: &str =
    "crates/database/pg-compat/src/bridge/expr.rs typed_literal, check_float8_underflow";
const CASES: &str = "tools/integration-test/tests/testo/pg_compat/float8_underflow.rs nonzero_double_precision_literals_cannot_vanish";

pub(super) const PROPERTIES: &[Property] = &[
    Property {
        family: "PgFloatUnderflow",
        name: "lost / kept",
        axis: Axis::Lean,
        anchor: ANCHOR,
        model_ref: "PgFloatUnderflow.lost / PgFloatUnderflow.kept",
        tiers: &[Tier::Contract],
        bound_by: CASES,
    },
    Property {
        family: "PgFloatUnderflow",
        name: "INV_Double",
        axis: Axis::Tla,
        anchor: ANCHOR,
        model_ref: "MC_PgFloatUnderflow_{Green,Red_Positive,Red_Negative,Red_Quoted,Red_Exponent,Red_Flush,Red_Text}.cfg",
        tiers: &[Tier::Contract],
        bound_by: CASES,
    },
];
