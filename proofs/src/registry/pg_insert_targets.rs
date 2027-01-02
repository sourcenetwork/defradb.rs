use super::{Axis::*, Property, Tier::*};

/// The PostgreSQL bridge turns each VALUES row into a field map.
pub(super) const CRATES: &str = "pg-compat";

const ANCHOR: &str = "crates/database/pg-compat/src/bridge/dml.rs validate_insert_targets, describe_target, translate_insert; crates/database/pg-compat/src/handler/mod.rs translation_error";
const TESTS: &str = "crates/database/pg-compat/src/bridge/tests.rs repeated_targets_fail_on_describe_and_execute; tools/integration-test/tests/testo/pg_compat/conflict_target.rs upsert_values_batch_is_atomic";

pub(super) const PROPERTIES: &[Property] = &[
    Property {
        family: "PG insert targets",
        name: "INV_Targets: Describe and translation independently reject every repeated target",
        axis: Tla,
        anchor: ANCHOR,
        model_ref: "MC_PgInsertTargets_{Green,Red_Describe,Red_Translate,Red_Forget}.cfg",
        tiers: &[Boundary],
        bound_by: TESTS,
    },
    Property {
        family: "PG insert targets",
        name: "scan / unique_targets: checking the earlier names accepts exactly the duplicate-free target lists",
        axis: Lean,
        anchor: ANCHOR,
        model_ref: "PgInsertTargets (lake build)",
        tiers: &[Boundary],
        bound_by: TESTS,
    },
];
