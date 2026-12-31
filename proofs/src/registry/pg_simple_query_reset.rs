use super::{Axis, Property, Tier};

pub(super) const CRATES: &str = "pg-compat";
const ANCHOR: &str = "crates/database/pg-compat/src/wire/process.rs dispatch";
const CASES: &str = "tools/integration-test/tests/testo/pg_compat/query_reset.rs a_simple_query_discards_only_the_unnamed_statement";

pub(super) const PROPERTIES: &[Property] = &[
    Property {
        family: "PgSimpleQueryReset",
        name: "cleared / named / fresh",
        axis: Axis::Lean,
        anchor: ANCHOR,
        model_ref:
            "PgSimpleQueryReset.cleared / PgSimpleQueryReset.named / PgSimpleQueryReset.fresh",
        tiers: &[Tier::Contract],
        bound_by: CASES,
    },
    Property {
        family: "PgSimpleQueryReset",
        name: "INV_QueryReset",
        axis: Axis::Tla,
        anchor: ANCHOR,
        model_ref:
            "MC_PgSimpleQueryReset_{Green,Red_Ok,Red_Empty,Red_Failed,Red_Named,Red_Fresh}.cfg",
        tiers: &[Tier::Contract],
        bound_by: CASES,
    },
];
