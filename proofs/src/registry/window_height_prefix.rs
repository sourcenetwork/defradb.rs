use super::{Axis, Property, Tier};

pub(super) const CRATES: &str = "db, integration-test";
const PLAN: &str = "crates/database/db/src/downsample/aggregate.rs aggregate_samples_into_windows, build_raw_source_samples; crates/database/db/src/downsample/parse.rs group_commit_values_by_height; crates/database/db/src/downsample/execute.rs process_source_doc_for_plan";
const CASE: &str = "tools/integration-test/tests/testo/downsample_windows.rs a_reverse_bucket_history_is_refused_before_publication";

pub(super) const PROPERTIES: &[Property] = &[
    Property {
        family: "Downsample progress covers a commit prefix",
        name: "Downsample progress covers a commit prefix",
        axis: Axis::Lean,
        anchor: PLAN,
        model_ref: "WindowHeightPrefix.orderedPair / reverse / sameBucket / closedPrefix",
        tiers: &[Tier::Behavioral],
        bound_by: CASE,
    },
    Property {
        family: "Downsample progress covers a commit prefix",
        name: "INV_Prefix",
        axis: Axis::Tla,
        anchor: PLAN,
        model_ref: "MC_WindowHeightPrefix_{Green,Red_Stop,Red_Equal,Red_Ignore,Red_Late,Red_Future,Red_Repeat,Red_Partial,Red_Skip}.cfg",
        tiers: &[Tier::Behavioral],
        bound_by: CASE,
    },
];
