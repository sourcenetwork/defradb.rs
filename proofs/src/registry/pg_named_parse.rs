use super::{Axis, Property, Tier};

pub(super) const CRATES: &str = "pg-compat, integration-test";
const ANCHOR: &str = "crates/database/pg-compat/src/wire/process.rs dispatch";
const CASES: &str = "tools/integration-test/tests/testo/pg_compat/duplicate_parse.rs a_named_statement_survives_a_duplicate_parse";

pub(super) const PROPERTIES: &[Property] = &[
    Property {
        family: "PgNamedParse",
        name: "duplicate / reusable / unnamed",
        axis: Axis::Lean,
        anchor: ANCHOR,
        model_ref: "PgNamedParse.duplicate / PgNamedParse.reusable / PgNamedParse.unnamed",
        tiers: &[Tier::Contract],
        bound_by: CASES,
    },
    Property {
        family: "PgNamedParse",
        name: "INV_StoredStatement",
        axis: Axis::Tla,
        anchor: ANCHOR,
        model_ref: "MC_PgNamedParse_{Green,Red_Allow,Red_Replace,Red_Unnamed,Red_Closed}.cfg",
        tiers: &[Tier::Contract],
        bound_by: CASES,
    },
];
