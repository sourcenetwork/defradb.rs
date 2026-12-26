use super::{Axis::*, Property, Tier::*};

pub(super) const CRATES: &str = "pg-compat";
pub(super) const PROPERTIES: &[Property] = &[
    Property {
        family: "Postgres average accumulation",
        name: "RepresentableMean / ExactMean / ScaledRange",
        axis: Tla,
        anchor: "crates/database/pg-compat/src/handler/having/average.rs Average::add, ScaledSum::add, Average::value",
        model_ref: "PgAverage.tla; MC_PgAverage_{Green,Red_*}.cfg",
        tiers: &[Boundary],
        bound_by: "tools/integration-test/tests/testo/pg_compat/having/average.rs average_keeps_representable_boundary_results",
    },
    Property {
        family: "Postgres average accumulation",
        name: "wide_sum_fits / append_bounds / opposite_cancellation / repeated_endpoint / opposite_weighted_bounds / normalized_sum_bounds",
        axis: Lean,
        anchor: "crates/database/pg-compat/src/handler/having/average.rs Average::add, ScaledSum::add, Average::value",
        model_ref: "PgAverage (lake build)",
        tiers: &[Boundary],
        bound_by: "tools/integration-test/tests/testo/pg_compat/having/average.rs average_keeps_representable_boundary_results",
    },
];
