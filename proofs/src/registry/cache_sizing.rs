use super::{Axis, Property, Tier};

pub(super) const CRATES: &str = "inputs";
const ANCHOR: &str =
    "crates/building-blocks/inputs/src/service.rs Inner::cache_answer, Inner::settle_all";
const CASES: &str =
    "crates/building-blocks/inputs/src/tests.rs cache_sizing_panic_releases_every_joined_flight";

pub(super) const PROPERTIES: &[Property] = &[
    Property {
        family: "CacheSizing",
        name: "delivered / not_cached / sibling",
        axis: Axis::Lean,
        anchor: ANCHOR,
        model_ref: "CacheSizing.delivered / CacheSizing.not_cached / CacheSizing.sibling",
        tiers: &[Tier::Contract],
        bound_by: CASES,
    },
    Property {
        family: "CacheSizing",
        name: "INV_Delivery",
        axis: Axis::Tla,
        anchor: ANCHOR,
        model_ref:
            "MC_CacheSizing_{Green,Red_Stuck,Red_Join,Red_Unsized,Red_Sibling,Red_Reuse}.cfg",
        tiers: &[Tier::Contract],
        bound_by: CASES,
    },
];
