use super::{Axis, Property, Tier};

pub(super) const CRATES: &str = "storage";
const ANCHOR: &str = "crates/engine/storage/src/backends/regolith/event_order.rs Drainer::apply_life, Drainer::complete, Drainer::forget";
const CASES: &str = "crates/engine/storage/src/backends/regolith/event_order.rs a_late_receipt_releases_the_settled_slot";

pub(super) const PROPERTIES: &[Property] = &[
    Property {
        family: "LateReceipt",
        name: "late / early / holding / finished",
        axis: Axis::Lean,
        anchor: ANCHOR,
        model_ref:
            "LateReceipt.late / LateReceipt.early / LateReceipt.holding / LateReceipt.finished",
        tiers: &[Tier::Contract],
        bound_by: CASES,
    },
    Property {
        family: "LateReceipt",
        name: "INV_Slot",
        axis: Axis::Tla,
        anchor: ANCHOR,
        model_ref:
            "MC_LateReceipt_{Green,Red_Late,Red_Attach,Red_Early,Red_Hooks,Red_Lost,Red_Twice}.cfg",
        tiers: &[Tier::Contract],
        bound_by: CASES,
    },
];
