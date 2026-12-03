use super::{Axis::*, Property, Tier::*};

/// The crates this family's models cover.
pub(super) const CRATES: &str = "net";

pub(super) const PROPERTIES: &[Property] = &[
    Property {
        family: "System roots loader",
        name: "INV_AtMostOneSuccessfulSpawn / INV_LoadingBackedByThreadOrRoots / INV_NoCachedSpawnError / INV_OkResultMatchesRoots / LIVE_AllCallersSucceed: at most one OS loader thread is spawned, concurrent callers wake without lost notifications, and transient spawn failures retry without caching an error",
        axis: Tla,
        anchor: "crates/building-blocks/net/src/tls.rs SystemRootsLoader::get_with, SystemRootsLoader::finish, LazyTls::get_with",
        model_ref: "MC_SystemRootsLoader_{Green,Red_ClearLoadingOnFinish,Red_CacheSpawnFailure,Red_ForgetClearOnSpawnFail,Red_LateNotified}.cfg",
        tiers: &[Boundary],
        bound_by: "crates/building-blocks/net/src/tls.rs system_roots_loader_bounds_concurrent_dials_to_one_thread, lazy_tls_retries_after_transient_spawn_failure, lazy_tls_without_system_roots_spawns_no_loader_thread",
    },
    Property {
        family: "System roots loader",
        name: "totalSpawns_le_one / loading_backed_by_owner_or_roots / spawn_fail_leaves_empty_and_retryable / loaded_stays_loaded_and_latched: unbounded-caller conservation of the election token guarantees at most one spawn, no stranded flag, retryable spawn failures, and permanent latching once loaded",
        axis: Lean,
        anchor: "crates/building-blocks/net/src/tls.rs SystemRootsLoader::get_with, SystemRootsLoader::finish",
        model_ref: "SystemRootsLoader.totalSpawns_le_one, loading_backed_by_owner_or_roots, spawn_fail_leaves_empty_and_retryable, and loaded_stays_loaded_and_latched (lake build)",
        tiers: &[Boundary],
        bound_by: "crates/building-blocks/net/src/tls.rs system_roots_loader_bounds_concurrent_dials_to_one_thread, lazy_tls_retries_after_transient_spawn_failure",
    },
];
