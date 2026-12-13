use super::{Axis::*, Property, Tier::*};

/// The crates this family's models cover.
pub(super) const CRATES: &str = "vera";

pub(super) const PROPERTIES: &[Property] = &[
    Property {
        // A foreign home is trusted only through its ML-DSA committee
        // schedule: the trust root is checked before any policy routes to
        // it, a later committee is admitted only when the one before it
        // certified it, and a block of an epoch not yet proven is
        // unavailable rather than a denial.
        family: "Vera foreign home trust",
        name: "INV_RoutedOnlyVerifiedRoot / INV_NoForgedCommittee / INV_NoForgedAnswer / INV_UnprovenNeverRefused: no policy routes to a home whose trust root does not verify, no uncertified committee is held, no answer comes from one, and an unproven epoch is never a refusal",
        axis: Tla,
        anchor: "crates/engine/vera/src/foreign.rs ForeignPolicies::add_with_transport, crates/engine/vera/src/vera_rs/foreign_home_trust.rs ForeignHomeTrust::schedule, crates/engine/vera/src/vera_rs/provider/foreign.rs ForeignProvider::connect, crates/engine/vera/src/vera_rs/provider/lineage.rs unproven",
        model_ref: "MC_ForeignHomeTrust_{Green,Red_NoRootCheck,Red_AdmitsUncertified,Red_UnprovenRefuses}.cfg",
        tiers: &[Boundary],
        bound_by: "",
    },
    Property {
        // The foreign home's light-client name is injective in its genesis,
        // and the committee schedule stays contiguous from epoch 0.
        family: "Vera foreign home trust",
        name: "name_injective / admits_contiguous / checked_only_when_held / beyond_latest_unproven: distinct homes get distinct client names, admitted committees stay contiguous, and only held epochs are checked",
        axis: Lean,
        anchor: "crates/engine/vera/src/vera_rs/foreign_home_trust.rs ForeignHomeTrust::schedule",
        model_ref: "ForeignHomeTrust (lake build)",
        tiers: &[Boundary],
        bound_by: "",
    },
];
