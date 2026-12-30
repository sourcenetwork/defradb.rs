use super::{Axis, Property, Tier};

pub(super) const CRATES: &str = "storage";
const ANCHOR: &str =
    "crates/engine/storage/src/backends/regolith/post_commit.rs PostCommit::committed, run_hook";
const CASES: &str = "crates/engine/storage/tests/integration/ordered_event_receipt.rs ordered_hook_panics_leave_the_commit_and_later_callbacks_intact";

pub(super) const PROPERTIES: &[Property] = &[
    Property {
        family: "A hook panic cannot truncate post-commit work",
        name: "samePanic / complete / reported",
        axis: Axis::Lean,
        anchor: ANCHOR,
        model_ref: "HookBoundary.samePanic / HookBoundary.complete / HookBoundary.reported",
        tiers: &[Tier::Contract],
        bound_by: CASES,
    },
    Property {
        family: "A hook panic cannot truncate post-commit work",
        name: "INV_Hooks",
        axis: Axis::Tla,
        anchor: ANCHOR,
        model_ref: "MC_HookBoundary_{Green,Red_Factory,Red_Poll,Red_Undo,Red_Skip,Red_Twice}.cfg",
        tiers: &[Tier::Contract],
        bound_by: CASES,
    },
];
