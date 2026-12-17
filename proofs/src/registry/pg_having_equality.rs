use super::{Axis::*, Property, Tier::*};

pub(super) const CRATES: &str = "pg-compat";

// These comparison models cover only already computed numbers. The native
// scenario observes that decision over PostgreSQL, and the unit test also
// checks both predicates at the old epsilon boundary.
const EXACT_COMPARISON_WITNESSES: &str = concat!(
    "tools/integration-test/tests/testo/pg_compat.rs having_tiny_average_is_not_zero; ",
    "crates/database/pg-compat/src/handler/query_aggregate.rs having_tiny_average_is_not_zero",
);

pub(super) const PROPERTIES: &[Property] = &[
    // Compare the result already computed by the aggregate. Floating-point
    // accumulation and the row encoder are outside this contract.
    Property {
        family: "Postgres HAVING equality",
        name: "INV_ExactEquality / INV_ExactInequality",
        axis: Tla,
        anchor: "crates/database/pg-compat/src/handler/query_aggregate.rs evaluate_single_having",
        model_ref:
            "PgHavingEquality.tla; MC_PgHavingEquality_{Green,Red_Equality,Red_Inequality}.cfg",
        tiers: &[Boundary],
        bound_by: EXACT_COMPARISON_WITNESSES,
    },
    Property {
        family: "Postgres HAVING equality",
        name: "exact_partition / epsilon_swaps_nearby_value / epsilon_omits_boundary_value",
        axis: Lean,
        anchor: "crates/database/pg-compat/src/handler/query_aggregate.rs evaluate_single_having",
        model_ref: "PgHavingEquality (lake build)",
        tiers: &[Boundary],
        bound_by: EXACT_COMPARISON_WITNESSES,
    },
];
