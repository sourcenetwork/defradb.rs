use super::{Axis, Property, Tier};

pub(super) const CRATES: &str = "workers";
const ANCHOR: &str = "crates/foundation/workers/src/pool/background.rs spawn_background / Background::is_finished / abort / poll";
const CASES: &str = "crates/foundation/workers/src/pool/datapath_tests.rs background_status_tracks_the_daemon_without_polling_the_handle / background_work_stops_when_aborted_and_does_not_hold_up_shutdown";

pub(super) const PROPERTIES: &[Property] = &[
    Property {
        family: "Unpolled background task status",
        name: "running / ended / retained",
        axis: Axis::Lean,
        anchor: ANCHOR,
        model_ref: "BackgroundStatus.running / BackgroundStatus.ended / BackgroundStatus.retained",
        tiers: &[Tier::Contract],
        bound_by: CASES,
    },
    Property {
        family: "Unpolled background task status",
        name: "INV_Status",
        axis: Axis::Tla,
        anchor: ANCHOR,
        model_ref: "MC_BackgroundStatus_{Green,Red_Launch,Red_Stale,Red_Consume}.cfg",
        tiers: &[Tier::Contract],
        bound_by: CASES,
    },
];
