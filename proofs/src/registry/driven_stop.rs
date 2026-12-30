use super::{Axis, Property, Tier};

pub(super) const CRATES: &str = "workers";
const ANCHOR: &str = "crates/foundation/workers/src/pool/driven.rs Driver::block_on, stop";
const CASES: &str = "crates/foundation/workers/src/pool/tests.rs abandon_ends_a_driven_wait_without_discarding_a_finished_result";

pub(super) const PROPERTIES: &[Property] = &[
    Property {
        family: "Abandoned driven waits release their local worker",
        name: "ready / stopped / drain / once",
        axis: Axis::Lean,
        anchor: ANCHOR,
        model_ref: "DrivenStop.ready / DrivenStop.stopped / DrivenStop.drain / DrivenStop.once",
        tiers: &[Tier::Contract],
        bound_by: CASES,
    },
    Property {
        family: "Abandoned driven waits release their local worker",
        name: "INV_Driven",
        axis: Axis::Tla,
        anchor: ANCHOR,
        model_ref:
            "MC_DrivenStop_{Green,Red_Lost,Red_Drain,Red_Spin,Red_Retain,Red_Signal,Red_Twice}.cfg",
        tiers: &[Tier::Contract],
        bound_by: CASES,
    },
];
