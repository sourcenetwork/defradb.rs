use super::{Axis, Property, Tier};

pub(super) const CRATES: &str = "events";
const ANCHOR: &str = "crates/foundation/events/src/subscription.rs into_receiver / dropped_count / check_and_reset_dropped / crates/foundation/events/src/channel_bus.rs record_overflow";
const CASES: &str = "crates/foundation/events/tests/unit/channel_bus.rs receiver_counts_overflow_and_keeps_delivering_after_reset / receiver_counts_losses_before_and_after_conversion / receiver_reports_loss_after_draining_a_queue_closed_by_overflow";

pub(super) const PROPERTIES: &[Property] = &[
    Property {
        family: "Loss counts on a raw subscription receiver",
        name: "acrossConversion / resetOnce / closePreserves",
        axis: Axis::Lean,
        anchor: ANCHOR,
        model_ref:
            "ReceiverLoss.acrossConversion / ReceiverLoss.resetOnce / ReceiverLoss.closePreserves",
        tiers: &[Tier::Contract],
        bound_by: CASES,
    },
    Property {
        family: "Loss counts on a raw subscription receiver",
        name: "INV_Loss",
        axis: Axis::Tla,
        anchor: ANCHOR,
        model_ref: "MC_ReceiverLoss_{Green,Red_Detach,Red_Clear,Red_Stale}.cfg",
        tiers: &[Tier::Contract],
        bound_by: CASES,
    },
];
