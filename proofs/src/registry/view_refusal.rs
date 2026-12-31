use super::{Axis, Property, Tier};

pub(super) const CRATES: &str = "datastore";
const ANCHOR: &str = "crates/engine/datastore/src/txn.rs BasicTxn::commit";
const CASES: &str = "crates/engine/datastore/tests/shared_views.rs retained_view_refusal_awaits_direct_abort_callbacks";

pub(super) const PROPERTIES: &[Property] = &[
    Property {
        family: "ViewRefusal",
        name: "refusal / released",
        axis: Axis::Lean,
        anchor: ANCHOR,
        model_ref: "ViewRefusal.refusal / ViewRefusal.released",
        tiers: &[Tier::Contract],
        bound_by: CASES,
    },
    Property {
        family: "ViewRefusal",
        name: "INV_Cleanup",
        axis: Axis::Tla,
        anchor: ANCHOR,
        model_ref: "MC_ViewRefusal_{Green,Red_Lost,Red_Early,Red_Double,Red_Write}.cfg",
        tiers: &[Tier::Contract],
        bound_by: CASES,
    },
];
