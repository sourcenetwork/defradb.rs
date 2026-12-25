use super::{Axis::*, Property, Tier::*};

/// The crates this family's models cover.
pub(super) const CRATES: &str = "p2p";

pub(super) const PROPERTIES: &[Property] = &[
    Property {
        // A root that contends for a block another arriving document owns is
        // recorded in the pending table and retried once the owner releases it.
        family: "Parked DAG wake",
        name: "INV_NoParkedRootWithoutRecord / EveryParkedRootIsStoredOrDropped",
        axis: Tla,
        anchor: "crates/database/p2p/src/sync/manager/process/pending_dag.rs SyncManager::defer_pending_dag_for_storage; crates/database/p2p/src/sync/coordinator/event_handler/car.rs handle_car_fetch_response_inner",
        model_ref: "MC_ParkedDagWake_{Green,Red_UnregisteredDropped,Red_NoWake}.cfg",
        tiers: &[Boundary],
        bound_by: "",
    },
];
