use super::{Axis, Property, Tier};

pub(super) const CRATES: &str = "workers";
const ANCHOR: &str = "crates/foundation/workers/src/topology/linux.rs topology; crates/foundation/workers/src/topology/mod.rs Topology::fallback";
const CASES: &str =
    "crates/foundation/workers/src/topology/linux.rs missing_sysfs_keeps_the_affinity_cpu_numbers";

pub(super) const PROPERTIES: &[Property] = &[
    Property {
        family: "Linux fallback placement preserves affinity identifiers",
        name: "safe / retained / synthetic",
        axis: Axis::Lean,
        anchor: ANCHOR,
        model_ref: "AffinityFallback.safe / AffinityFallback.retained / AffinityFallback.synthetic",
        tiers: &[Tier::Contract],
        bound_by: CASES,
    },
    Property {
        family: "Linux fallback placement preserves affinity identifiers",
        name: "INV_Affinity",
        axis: Axis::Tla,
        anchor: ANCHOR,
        model_ref: "MC_AffinityFallback_{Green,Red_Renumber,Red_Empty,Red_Truncate,Red_Custom,Red_Spread}.cfg",
        tiers: &[Tier::Contract],
        bound_by: CASES,
    },
];
