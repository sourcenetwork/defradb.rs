use super::{Axis, Property, Tier};

pub(super) const CRATES: &str = "storage";
const ANCHOR: &str = "crates/engine/storage/src/backends/regolith/event_order.rs EventOrder::bind, EventOrder::hand_over, EventOrder::drain";
const CASES: &str = "crates/engine/storage/src/backends/regolith/event_order.rs a_late_commit_dispatches_off_the_receipt_thread, a_late_abort_releases_only_the_later_ready_event";

pub(super) const PROPERTIES: &[Property] = &[
    Property {
        family: "ReceiptDispatch",
        name: "pending / committed / aborted",
        axis: Axis::Lean,
        anchor: ANCHOR,
        model_ref: "ReceiptDispatch.pending / ReceiptDispatch.committed / ReceiptDispatch.aborted",
        tiers: &[Tier::Contract],
        bound_by: CASES,
    },
    Property {
        family: "ReceiptDispatch",
        name: "INV_Delivery",
        axis: Axis::Tla,
        anchor: ANCHOR,
        model_ref:
            "MC_ReceiptDispatch_{Green,Red_Early,Red_Miss,Red_Inline,Red_Twice,Red_Abort,Red_Hold}.cfg",
        tiers: &[Tier::Contract],
        bound_by: CASES,
    },
];
