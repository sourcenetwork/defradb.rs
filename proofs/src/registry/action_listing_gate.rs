use super::{Axis, Property, Tier};

pub(super) const CRATES: &str = "db, defra-node, integration-test";

pub(super) const PROPERTIES: &[Property] = &[
    Property {
        family: "Collection action listing gate",
        name: "The listing sees the registered action or reports expiry",
        axis: Axis::Tla,
        anchor: "crates/database/db/src/database/action.rs::register_action_with_subject",
        model_ref: "MC_ActionListingGate_{Green,Red_EarlyEntry,Red_EarlyListing,Red_EarlyRelease,Red_ExpiredListing}.cfg",
        tiers: &[Tier::Boundary],
        bound_by: "",
    },
    Property {
        family: "Collection action listing gate",
        name: "Rust and Go preserve the first event that ends the hold",
        axis: Axis::Lean,
        anchor: "tools/integration-test/src/action_gate.rs::end_hold",
        model_ref: "ActionListingGate.endHold_matches_files and endHold_keeps_winner (lake build)",
        tiers: &[Tier::Boundary],
        bound_by: "",
    },
];
