use super::{Axis::*, Property, Tier::*};

/// The crates this family's models cover.
pub(super) const CRATES: &str = "p2p";

pub(super) const PROPERTIES: &[Property] = &[
    Property {
        family: "DAG fetch provider ranking",
        name: "INV_FirstProgress / INV_Completed: a silent first rotation reaches the serving peer despite an elapsed quantum",
        axis: Tla,
        anchor: "crates/database/p2p/src/sync/coordinator/dag_fetcher.rs fetch_dag_attempt, poll_fetch_blocks_rotating",
        model_ref: "MC_DagFetchFirstProgress_{Green,Red_Walk,Red_Rotation}.cfg",
        tiers: &[Boundary],
        bound_by: "",
    },
    Property {
        family: "DAG fetch provider ranking",
        name: "no_progress_keeps_rotating / productive_yields_at_quantum / preemption_requires_progress",
        axis: Lean,
        anchor: "crates/database/p2p/src/sync/coordinator/dag_fetcher.rs fetch_dag_attempt, poll_fetch_blocks_rotating",
        model_ref: "DagFetchFirstProgress (lake build)",
        tiers: &[Boundary],
        bound_by: "",
    },
    Property {
        family: "DAG fetch provider ranking",
        name: "INV_WaitBounded — one attempt waits at most a rotation of stalls plus its free refusals, however many batches",
        axis: Tla,
        anchor: "crates/database/p2p/src/sync/coordinator/dag_fetcher.rs fetch_dag_attempt, free_refusals_for_window, poll_fetch_blocks_rotating, window_outcome; crates/database/p2p/src/sync/coordinator/dag_retry.rs FAST_REFUSAL, MAX_FREE_REFUSALS",
        model_ref: "MC_DagFetchBudget_{Green,Red_SlowIsRefusal,Red_Uncapped,Red_NoCheck}.cfg",
        tiers: &[Boundary],
        bound_by: "",
    },
    Property {
        family: "DAG fetch provider ranking",
        name: "INV_FirstAnswer / INV_Quantum — start the response watchdog at handoff and retain an active walk deadline",
        axis: Tla,
        anchor: "crates/database/p2p/src/sync/coordinator/dag_fetcher.rs poll_fetch_rooted_provider, poll_fetch_blocks, FetchWindow::deadline",
        model_ref: "MC_DagFetchWatchdog_{Green,Red_Early,Red_Renew}.cfg",
        tiers: &[Boundary],
        bound_by: "crates/database/p2p/src/sync/coordinator/dag_fetcher_tests.rs the_completion_watchdog_starts_at_handoff, a_productive_fetch_keeps_its_absolute_quantum",
    },
    Property {
        family: "DAG fetch provider ranking",
        name: "place_within_clock / ordinary_wait_is_exact / unrepresentable_wait_lands_at_the_edge / grace_never_shortens / firstAnswerFits / quantumPreserved",
        axis: Lean,
        anchor: "crates/database/p2p/src/sync/coordinator/dag_fetcher.rs deadline_after, FetchWindow::deadline; crates/surfaces/p2p-adapter/src/transport_version_syncer.rs block_wait_deadline",
        model_ref: "Deadline (lake build)",
        tiers: &[Boundary],
        bound_by: "",
    },
    Property {
        family: "DAG fetch provider ranking",
        name: "rank_perm / rank_keeps_healthy_source_first / rank_all_healthy / next_delay_in_range / stale_starts_over / forget_keeps_fresh / forget_drops_stale",
        axis: Lean,
        anchor: "crates/database/p2p/src/sync/coordinator/provider_health.rs ProviderHealth::rank, record_fast_failure, forget_stale, Cooldown::is_stale",
        model_ref: "ProviderHealth (lake build)",
        tiers: &[Boundary],
        bound_by: "",
    },
];
