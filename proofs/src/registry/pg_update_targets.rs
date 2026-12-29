use super::{Axis::*, Property, Tier::*};

pub(super) const CRATES: &str = "pg-compat";

const CASES: &str = "tools/integration-test/tests/testo/pg_compat/update_targets.rs a_repeated_assignment_leaves_the_batch_untouched";
const ANCHOR: &str =
    "crates/database/pg-compat/src/bridge/dml.rs validate_assignment_targets, describe_target";

pub(super) const PROPERTIES: &[Property] = &[
    Property {
        family: "Postgres UPDATE targets",
        name: "INV_Batch",
        axis: Tla,
        anchor: ANCHOR,
        model_ref: "MC_PgUpdateTargets_{Green,Red_Fold,Red_Prefix,Red_SkipConflict,Red_SkipDescribe,Red_SkipExecute}.cfg",
        tiers: &[Boundary],
        bound_by: CASES,
    },
    Property {
        family: "Postgres UPDATE targets",
        name: "exact_targets / no_prefix",
        axis: Lean,
        anchor: ANCHOR,
        model_ref: "PgUpdateTargets (lake build)",
        tiers: &[Boundary],
        bound_by: CASES,
    },
];
