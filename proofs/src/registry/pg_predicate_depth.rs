use super::{Axis::*, Property, Tier::*};

pub(super) const CRATES: &str = "pg-compat";

// The parser tests cover grouping and the wire scenario observes admission.
// Neither instrumentally binds the SQL tokenizer to the model's inputs.
const WITNESSES: &str = concat!(
    "crates/database/pg-compat/src/bridge/tests.rs predicate_depth_follows_boolean_grouping; ",
    "tools/integration-test/tests/testo/pg_compat/predicate_depth.rs where_and_having_bound_boolean_depth",
);

pub(super) const PROPERTIES: &[Property] = &[
    Property {
        family: "Postgres predicate depth",
        name: "INV_Bounded / INV_Independent",
        axis: Tla,
        anchor: "crates/database/pg-compat/src/bridge/parser.rs parse_tokens",
        model_ref: "PgPredicateDepth.tla; MC_PgPredicateDepth_{Green,Red_*}.cfg",
        tiers: &[Boundary],
        bound_by: WITNESSES,
    },
    Property {
        family: "Postgres predicate depth",
        name: "chain_depth / branches_fit / boundary",
        axis: Lean,
        anchor: "crates/database/pg-compat/src/bridge/parser.rs check_depth",
        model_ref: "PgPredicateDepth (lake build)",
        tiers: &[Boundary],
        bound_by: WITNESSES,
    },
];
