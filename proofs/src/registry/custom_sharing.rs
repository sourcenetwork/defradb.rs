use super::{Axis, Property, Tier};

pub(super) const CRATES: &str = "workers";
const ANCHOR: &str = "crates/foundation/workers/src/placement/mod.rs plan / custom";
const CASES: &str = "crates/foundation/workers/src/placement/tests.rs custom_singletons_report_forced_cpu_sharing / custom_masks_with_alternatives_do_not_force_sharing";

pub(super) const PROPERTIES: &[Property] = &[
    Property {
        family: "Custom worker CPU sharing",
        name: "shared / disjoint / alternatives",
        axis: Axis::Lean,
        anchor: ANCHOR,
        model_ref: "CustomSharing.shared / CustomSharing.disjoint / CustomSharing.alternatives",
        tiers: &[Tier::Contract],
        bound_by: CASES,
    },
    Property {
        family: "Custom worker CPU sharing",
        name: "INV_Sharing",
        axis: Axis::Tla,
        anchor: ANCHOR,
        model_ref: "MC_CustomSharing_{Green,Red_Raw,Red_Overlap,Red_Silent}.cfg",
        tiers: &[Tier::Contract],
        bound_by: CASES,
    },
];
