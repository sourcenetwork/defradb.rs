use super::{Axis, Property, Tier};

pub(super) const CRATES: &str = "workers";
const ANCHOR: &str = "crates/foundation/workers/src/pool/mod.rs PoolShared::shutdown, Handle::drop";
const CASES: &str = "crates/foundation/workers/src/pool/tests.rs last_drop_preserves_a_requested_drain_but_not_an_unrequested_one";

pub(super) const PROPERTIES: &[Property] = &[
    Property {
        family: "FinalHandle",
        name: "drain / stop",
        axis: Axis::Lean,
        anchor: ANCHOR,
        model_ref: "FinalHandle.drain / FinalHandle.stop",
        tiers: &[Tier::Contract],
        bound_by: CASES,
    },
    Property {
        family: "FinalHandle",
        name: "INV_Drain",
        axis: Axis::Tla,
        anchor: ANCHOR,
        model_ref: "MC_FinalHandle_{Green,Red_Cancel,Red_Leak,Red_Revive}.cfg",
        tiers: &[Tier::Contract],
        bound_by: CASES,
    },
];
