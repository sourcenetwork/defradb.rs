use super::{Axis, Property, Tier};

pub(super) const CRATES: &str = "db, integration-test";
const PLAN: &str = "crates/database/db/src/downsample/execute.rs DB::latest_doc_priority_in, DB::refresh_source, DB::process_source_doc_for_plan, WindowWrite::write";
const CASE: &str = "tools/integration-test/tests/testo/downsample_windows/race.rs sample_before_publication_attempt_is_included, sample_before_commit_forces_reaggregation";

pub(super) const PROPERTIES: &[Property] = &[
    Property {
        family: "Downsample publication validation",
        name: "Downsample publication validation",
        axis: Axis::Lean,
        anchor: PLAN,
        model_ref: "WindowSourceFence.publish / replay",
        tiers: &[Tier::Contract],
        bound_by: CASE,
    },
    Property {
        family: "Downsample publication validation",
        name: "INV_Window",
        axis: Axis::Tla,
        anchor: PLAN,
        model_ref: "MC_WindowSourceFence_{Green,Red_Capture,Red_NoFence,Red_Replay,Red_Late,Red_Duplicate,Red_Cursor,Red_Repeat}.cfg",
        tiers: &[Tier::Contract],
        bound_by: CASE,
    },
];
