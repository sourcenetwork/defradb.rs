use super::{Axis::*, Property, Tier::*};

pub(super) const CRATES: &str = "pg-compat";
const CASES: &str = "tools/integration-test/tests/testo/pg_compat/counter_assignments.rs setting_a_counter_cannot_increment_it";
const ANCHOR: &str =
    "crates/database/pg-compat/src/handler/execute.rs set_assignments, assignment_types";

pub(super) const PROPERTIES: &[Property] = &[
    Property {
        family: "Postgres counter assignments",
        name: "INV_Set",
        axis: Tla,
        anchor: ANCHOR,
        model_ref: "MC_PgCounterAssignment_{Green,Red_Update,Red_Upsert,Red_Positive,Red_Signed,Red_Partial,Red_Live,Red_Stuck}.cfg",
        tiers: &[Boundary],
        bound_by: CASES,
    },
    Property {
        family: "Postgres counter assignments",
        name: "register_only / no_increment",
        axis: Lean,
        anchor: ANCHOR,
        model_ref: "PgCounterAssignment (lake build)",
        tiers: &[Boundary],
        bound_by: CASES,
    },
];
