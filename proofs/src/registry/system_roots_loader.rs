use super::{Axis::*, Property, Tier::*};

/// The crates this family's models cover.
pub(super) const CRATES: &str = "net";

pub(super) const PROPERTIES: &[Property] = &[
    Property {
        family: "System roots loader",
        name: "INV_OneLoaderAtATime / INV_SpawnsFollowPanics / INV_LoadingBackedByThreadOrRoots / INV_NoCachedError / INV_OkResultMatchesRoots / INV_OneLoadPerCall / INV_FreshSnapshotAtSpawn / LIVE_AllCallersSucceed: one OS loader thread at a time and none after a load succeeds, concurrent callers wake without lost notifications, neither a transient spawn failure nor a loader panic is cached, each call starts at most one load and only on a panic snapshot that is still current, and retrying callers eventually load the roots",
        axis: Tla,
        anchor: "crates/building-blocks/net/src/tls.rs SystemRootsLoader::get_with, SystemRootsLoader::finish, SystemRootsLoader::fail, spawn_loader_thread, LazyTls::get_with",
        model_ref: "MC_SystemRootsLoader_{Green,Red_ClearLoadingOnFinish,Red_CacheSpawnFailure,Red_ForgetClearOnSpawnFail,Red_LateNotified,Red_CachePanic,Red_NoPanicCheck,Red_NoWonCheck,Red_NoElection}.cfg",
        tiers: &[Boundary],
        bound_by: "crates/building-blocks/net/src/tls.rs system_roots_loader_bounds_concurrent_dials_to_one_thread, lazy_tls_retries_after_transient_spawn_failure, a_spawn_failure_wakes_a_waiting_dial_to_start_the_next_load, a_panicked_root_load_fails_its_waiters_and_a_later_dial_loads_again, lazy_tls_without_system_roots_spawns_no_loader_thread",
    },
    Property {
        family: "System roots loader",
        name: "one_loader_at_a_time / totalSpawns_le_panics_succ / loading_backed_by_owner_or_roots / spawn_fail_leaves_empty_and_retryable / panic_leaves_empty_and_retryable / loaded_stays_loaded_and_latched: unbounded-caller conservation of the election token guarantees one loader at a time, a spawn after the first only after a panic, no stranded flag, retryable spawn failures and panics, and permanent latching once loaded",
        axis: Lean,
        anchor: "crates/building-blocks/net/src/tls.rs SystemRootsLoader::get_with, SystemRootsLoader::finish, SystemRootsLoader::fail",
        model_ref: "SystemRootsLoader.one_loader_at_a_time, totalSpawns_le_panics_succ, loading_backed_by_owner_or_roots, spawn_fail_leaves_empty_and_retryable, panic_leaves_empty_and_retryable, and loaded_stays_loaded_and_latched (lake build)",
        tiers: &[Boundary],
        bound_by: "crates/building-blocks/net/src/tls.rs system_roots_loader_bounds_concurrent_dials_to_one_thread, lazy_tls_retries_after_transient_spawn_failure, a_spawn_failure_wakes_a_waiting_dial_to_start_the_next_load, a_panicked_root_load_fails_its_waiters_and_a_later_dial_loads_again",
    },
];
