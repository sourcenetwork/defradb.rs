use super::{Axis::*, Property, Tier::*};

/// The crates this family's models cover.
pub(super) const CRATES: &str = "p2p";

pub(super) const PROPERTIES: &[Property] = &[
    Property {
        // A root that contends for a block another arriving document owns is
        // recorded in the pending table, or dropped unrecorded when the table is
        // full, and retried once the owner releases it; a parked placeholder
        // never replaces or stands in for a registration.
        family: "Parked DAG wake",
        name: "INV_NoParkedRootWithoutRecord / INV_PushedRootStaysRegistered / EveryParkedRootIsStoredOrDropped",
        axis: Tla,
        anchor: "crates/database/p2p/src/sync/manager/process/pending_dag.rs SyncManager::defer_pending_dag_for_storage; crates/database/p2p/src/sync/manager/process/pending_dag.rs SyncManager::clear_released_storage_blockers; crates/database/p2p/src/sync/coordinator/event_handler/car.rs handle_car_fetch_response_inner; crates/database/p2p/src/sync/coordinator/dag_fetcher.rs poll_fetch_dag_claimed",
        model_ref: "MC_ParkedDagWake_{Green,Red_UnregisteredDropped,Red_NoWake,Red_AttemptEndOverwritesWake,Red_PlaceholderReplaces,Red_PlaceholderCountedDurable}.cfg",
        tiers: &[Boundary],
        bound_by: "",
    },
    Property {
        // The retry clock looks which waits are over and then clears them in
        // two steps; a document told to wait for a newer block in between
        // keeps that newer wait, because the clear compares the blocker it
        // saw with the one the entry has now.
        family: "Parked DAG wake",
        name: "INV_NoRetryWhileBlocked / EveryWaitEnds — a document is never due to retry while the block it was last told to wait for is still being stored, and every wait ends",
        axis: Tla,
        anchor: "crates/database/p2p/src/sync/manager/process/pending_dag.rs SyncManager::due_pending_dag_retries, SyncManager::clear_released_storage_blockers, SyncManager::defer_pending_dag_for_storage",
        model_ref: "MC_ParkedDagBlocker_{Green,Red_ClearsAny,Red_CollectsActive}.cfg",
        tiers: &[Boundary],
        bound_by: "crates/database/p2p/src/sync/manager/process/pending_dag_tests.rs clearing_a_released_blocker_keeps_a_newer_one, storage_contention_on_an_unregistered_root_is_retried_once_released",
    },
    Property {
        // Parking keeps the origin of an entry that is already there, a park
        // with no entry before it makes one of origin `Parked`, and the
        // comparing clear ends only the wait whose block was released.
        family: "Parked DAG wake",
        name: "ParkedDagEntry.park_keeps_origin / park_marks_new_root / park_records_blocker / clear_ends_its_own_wait / clear_keeps_newer_blocker / clear_keeps_origin / clearing_any_loses_newer_blocker — a park keeps the origin of an entry already there and marks a new root, and the comparing clear ends only the wait whose block was released",
        axis: Lean,
        anchor: "crates/database/p2p/src/sync/manager/process/pending_dag.rs SyncManager::defer_pending_dag_for_storage, SyncManager::clear_released_storage_blockers",
        model_ref: "ParkedDagEntry (lake build)",
        tiers: &[Boundary],
        bound_by: "crates/database/p2p/src/sync/manager/process/pending_dag_tests.rs clearing_a_released_blocker_keeps_a_newer_one, storage_contention_on_an_unregistered_root_is_retried_once_released",
    },
];
