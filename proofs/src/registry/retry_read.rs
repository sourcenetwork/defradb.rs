use super::{Axis, Property, Tier};

pub(super) const CRATES: &str = "storage";
const ANCHOR: &str = "crates/engine/storage/src/stores/peerstore.rs RegisterScopeMarkerAttempt::run, load_scope_markers, push_retry_marker_stats, admit_push_scope";
const CASES: &str = "crates/engine/storage/tests/integration/retry_schedule.rs malformed_schedules_are_not_missing_or_waiting";

pub(super) const PROPERTIES: &[Property] = &[
    Property {
        family: "Peer retry schedule decode errors stay distinct from absence",
        name: "invalid / absent / future",
        axis: Axis::Lean,
        anchor: ANCHOR,
        model_ref: "RetryRead.invalid / RetryRead.absent / RetryRead.future",
        tiers: &[Tier::Contract],
        bound_by: CASES,
    },
    Property {
        family: "Peer retry schedule decode errors stay distinct from absence",
        name: "INV_RetryRead",
        axis: Axis::Tla,
        anchor: ANCHOR,
        model_ref:
            "MC_RetryRead_{Green,Red_Input,Red_Write,Red_Page,Red_Admit,Red_Stats,Red_Leak}.cfg",
        tiers: &[Tier::Contract],
        bound_by: CASES,
    },
];
