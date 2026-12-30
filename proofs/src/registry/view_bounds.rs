use super::{Axis, Property, Tier};

pub(super) const CRATES: &str = "datastore";
const ANCHOR: &str = "crates/engine/datastore/src/multistore.rs prefix_iter_options";
const CASES: &str =
    "crates/engine/datastore/tests/next_page.rs one_sided_view_ranges_stop_inside_the_namespace";

pub(super) const PROPERTIES: &[Property] = &[
    Property {
        family: "ViewBounds",
        name: "namespaceOnly / narrow / isolated",
        axis: Axis::Lean,
        anchor: ANCHOR,
        model_ref: "ViewBounds.namespaceOnly / ViewBounds.narrow / ViewBounds.isolated",
        tiers: &[Tier::Contract],
        bound_by: CASES,
    },
    Property {
        family: "ViewBounds",
        name: "INV_Bounds",
        axis: Axis::Tla,
        anchor: ANCHOR,
        model_ref: "MC_ViewBounds_{Green,Red_Start,Red_End,Red_Widen}.cfg",
        tiers: &[Tier::Contract],
        bound_by: CASES,
    },
];
