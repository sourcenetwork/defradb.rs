use super::{Axis, Property, Tier};

pub(super) const CRATES: &str = "lens-host";
const ANCHOR: &str = "tools/lens-host/src/main.rs run";
const CASES: &str = "tools/lens-host/tests/config.rs the_host_and_database_share_document_limits";

pub(super) const PROPERTIES: &[Property] = &[
    Property {
        family: "LensHostLimits",
        name: "bounded / passthrough",
        axis: Axis::Lean,
        anchor: ANCHOR,
        model_ref: "LensHostLimits.bounded / LensHostLimits.passthrough",
        tiers: &[Tier::Contract],
        bound_by: CASES,
    },
    Property {
        family: "LensHostLimits",
        name: "INV_Profile",
        axis: Axis::Tla,
        anchor: ANCHOR,
        model_ref: "MC_LensHostLimits_{Green,Red_Fuel,Red_Ticks,Red_Period,Red_Memory,Red_Calls,Red_Empty,Red_Leak,Red_Reject}.cfg",
        tiers: &[Tier::Contract],
        bound_by: CASES,
    },
];
