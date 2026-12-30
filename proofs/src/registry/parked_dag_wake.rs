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
];
