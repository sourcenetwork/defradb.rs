use super::{Axis, Property, Tier};

pub(super) const CRATES: &str = "pg-compat, integration-test";
const ANCHOR: &str =
    "crates/database/pg-compat/src/bridge/expr.rs translate_binary_op, collect_terms";
const CASES: &str = "tools/integration-test/tests/testo/pg_compat/filter_chain.rs long_boolean_chains_keep_their_groups";

pub(super) const PROPERTIES: &[Property] = &[
    Property {
        family: "PgFilterChain",
        name: "associative / splice",
        axis: Axis::Lean,
        anchor: ANCHOR,
        model_ref: "PgFilterChain.associative / PgFilterChain.splice",
        tiers: &[Tier::Boundary],
        bound_by: CASES,
    },
    Property {
        family: "PgFilterChain",
        name: "INV_Filter",
        axis: Axis::Tla,
        anchor: ANCHOR,
        model_ref:
            "MC_PgFilterChain_{Green,Red_Pair,Red_Mix,Red_Not,Red_First,Red_Middle,Red_Last}.cfg",
        tiers: &[Tier::Boundary],
        bound_by: CASES,
    },
];
