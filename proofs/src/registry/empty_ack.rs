use super::{Axis, Property, Tier};

pub(super) const CRATES: &str = "storage";
const ANCHOR: &str = "crates/engine/storage/src/stores/peerstore.rs Peerstore::complete_marker_attempt, Peerstore::complete_scope";
const CASES: &str = "crates/engine/storage/tests/integration/retry_schedule.rs empty_acknowledgments_leave_heads_and_schedule_untouched";

pub(super) const PROPERTIES: &[Property] = &[
    Property {
        family: "Empty retry acknowledgments are ordered no-ops",
        name: "skipped / collection / position",
        axis: Axis::Lean,
        anchor: ANCHOR,
        model_ref: "EmptyAck.skipped / EmptyAck.collection / EmptyAck.position",
        tiers: &[Tier::Contract],
        bound_by: CASES,
    },
    Property {
        family: "Empty retry acknowledgments are ordered no-ops",
        name: "INV_Ack",
        axis: Axis::Tla,
        anchor: ANCHOR,
        model_ref: "MC_EmptyAck_{Green,Red_Direct,Red_Batch,Red_Replay,Red_Fenced,Red_Omit,Red_Collection}.cfg",
        tiers: &[Tier::Contract],
        bound_by: CASES,
    },
];
