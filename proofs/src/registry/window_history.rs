use super::{Axis, Property, Tier};

pub(super) const CRATES: &str = "db, integration-test";
const PLAN: &str = "crates/database/db/src/downsample/execute.rs DB::process_source_doc_for_plan, WindowWrite::write";
const CASE: &str = "tools/integration-test/tests/testo/downsample_windows/history.rs a_recreated_source_can_publish_from_a_lower_height, a_recreated_source_can_publish_at_the_same_height, a_recreated_source_keeps_the_first_sample_when_it_overtakes_the_old_height, an_unpurged_source_resumes_after_the_closed_window, a_second_live_source_cannot_reset_an_explicit_series";

pub(super) const PROPERTIES: &[Property] = &[
    Property {
        family: "Downsample source history",
        name: "Downsample source history",
        axis: Axis::Lean,
        anchor: PLAN,
        model_ref: "WindowHistory.replace / stale",
        tiers: &[Tier::Contract],
        bound_by: CASE,
    },
    Property {
        family: "Downsample source history",
        name: "INV_History",
        axis: Axis::Tla,
        anchor: PLAN,
        model_ref: "MC_WindowHistory_{Green,Red_Reuse,Red_Guard,Red_Forget,Red_Repeat,Red_Genesis,Red_Live,Red_Adopt,Red_Rewrite,Red_Short}.cfg",
        tiers: &[Tier::Contract],
        bound_by: CASE,
    },
];
