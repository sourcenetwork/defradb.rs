use super::{Axis, Property, Tier};

pub(super) const CRATES: &str = "storage";
const ANCHOR: &str = "crates/engine/storage/src/backends/regolith/slots.rs TxnSlots::quiesce";
const CASES: &str = "crates/engine/storage/src/backends/regolith/slots.rs live_iterator_holds_the_close_open, iterator_deadline_reports_pinned_readers";

pub(super) const PROPERTIES: &[Property] = &[
    Property {
        family: "SnapshotDrain",
        name: "pinned / active / clear",
        axis: Axis::Lean,
        anchor: ANCHOR,
        model_ref: "SnapshotDrain.pinned / SnapshotDrain.active / SnapshotDrain.clear",
        tiers: &[Tier::Contract],
        bound_by: CASES,
    },
    Property {
        family: "SnapshotDrain",
        name: "INV_Drain",
        axis: Axis::Tla,
        anchor: ANCHOR,
        model_ref: "MC_SnapshotDrain_{Green,Red_Slot,Red_Scan,Red_Budget,Red_Wake}.cfg",
        tiers: &[Tier::Contract],
        bound_by: CASES,
    },
];
