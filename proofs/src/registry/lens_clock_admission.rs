use super::{Axis, Property, Tier};

pub(super) const CRATES: &str = "lens";
const ANCHOR: &str = "crates/foundation/lens/src/engine/clock.rs start, StopOnDrop";
const CASES: &str = "crates/foundation/lens/src/wasm/tests.rs a_refused_pool_clock_stops_lens_work_before_input, a_queued_clock_ticks_until_the_last_store_drops";

pub(super) const PROPERTIES: &[Property] = &[
    Property {
        family: "LensClockAdmission",
        name: "refuses / queued / released",
        axis: Axis::Lean,
        anchor: ANCHOR,
        model_ref: "LensClockAdmission.refuses / LensClockAdmission.queued / LensClockAdmission.released",
        tiers: &[Tier::Contract],
        bound_by: CASES,
    },
    Property {
        family: "LensClockAdmission",
        name: "INV_Clock",
        axis: Axis::Tla,
        anchor: ANCHOR,
        model_ref: "MC_LensClockAdmission_{Green,Red_Reject,Red_Refused,Red_Ended,Red_Read,Red_Early,Red_Leak}.cfg",
        tiers: &[Tier::Contract],
        bound_by: CASES,
    },
];
