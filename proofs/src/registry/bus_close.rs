use super::{Axis, Property, Tier};

pub(super) const CRATES: &str = "events";
const ANCHOR: &str = "crates/foundation/events/src/channel_bus.rs ChannelBus::close";
const CASES: &str = "crates/foundation/events/tests/unit/channel_bus.rs a_second_close_finishes_disconnecting_both_registries";

pub(super) const PROPERTIES: &[Property] = &[
    Property {
        family: "Concurrent channel bus closes complete both registries",
        name: "closed / repeatClose / detached",
        axis: Axis::Lean,
        anchor: ANCHOR,
        model_ref: "BusClose.closed / BusClose.repeatClose / BusClose.detached",
        tiers: &[Tier::Contract],
        bound_by: CASES,
    },
    Property {
        family: "Concurrent channel bus closes complete both registries",
        name: "INV_Closed",
        axis: Axis::Tla,
        anchor: ANCHOR,
        model_ref: "MC_BusClose_{Green,Red_Admit,Red_Early,Red_Detach,Red_Raw,Red_Observer}.cfg",
        tiers: &[Tier::Contract],
        bound_by: CASES,
    },
];
