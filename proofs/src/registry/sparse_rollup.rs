use super::{Axis, Property, Tier};

pub(super) const CRATES: &str = "db, integration-test";
const PLAN: &str = "crates/database/db/src/downsample/aggregate.rs aggregate_samples_into_windows, build_rollup_source_samples; crates/database/db/src/downsample/execute.rs process_source_doc_for_plan";
const CASE: &str =
    "tools/integration-test/tests/testo/downsample_windows.rs a_later_child_closes_a_sparse_parent";

pub(super) const PROPERTIES: &[Property] = &[
    Property {
        family: "Completed parents in sparse downsample series",
        name: "Completed parents in sparse downsample series",
        axis: Axis::Lean,
        anchor: PLAN,
        model_ref: "SparseRollup.coverage / waitForTail / gap / empty",
        tiers: &[Tier::Behavioral],
        bound_by: CASE,
    },
    Property {
        family: "Completed parents in sparse downsample series",
        name: "INV_Windows",
        axis: Axis::Tla,
        anchor: PLAN,
        model_ref: "MC_SparseRollup_{Green,Red_Clock,Red_Early,Red_Local,Red_Mix,Red_Open,Red_Order,Red_Cursor,Red_Stall,Red_Repeat}.cfg",
        tiers: &[Tier::Behavioral],
        bound_by: CASE,
    },
];
