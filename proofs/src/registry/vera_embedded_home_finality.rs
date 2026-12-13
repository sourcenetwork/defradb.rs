use super::{Axis::*, Property, Tier::*};

/// The crates this family's models cover.
pub(super) const CRATES: &str = "vera-embedded";

pub(super) const PROPERTIES: &[Property] = &[Property {
    // The host's verified committee schedule is one Atom that admitters of
    // the next epoch's committee and refreshers of the accepted term
    // changes rewrite from different callers. Each rewrite is a
    // compare-and-swap against the snapshot it was built from, and an
    // admitter whose snapshot already trusts its epoch returns, so no
    // committee or term change is lost to a race, the trusted epochs stay
    // in order, and a caller that lost the race to the same committee is
    // not refused.
    family: "Embedded Vera home finality",
    name: "INV_Contiguous / INV_NoLostEpoch / INV_NoLostTerm / INV_NoSpuriousRefusal: racing admitters and term refreshers lose no trusted committee or term change, the trusted epochs stay 0, 1, 2 in order, and no caller is refused for a committee already trusted",
    axis: Tla,
    anchor: "crates/engine/vera-embedded/src/host/finality.rs HomeFinality::admit, HomeFinality::refresh_terms, HostedNode::refresh_finality_through; crates/engine/vera-embedded/src/host/device_list.rs HostedNode::verify_device_transport, HostedNode::checked_device_transport",
    model_ref: "MC_HomeFinality_{Green,Red_BlindSwap,Red_NoEpochGuard}.cfg",
    tiers: &[Boundary],
    bound_by: "crates/engine/vera-embedded/tests/hosted_node/device_transport.rs an_enrolled_device_transport_key_verifies_and_a_mismatched_context_is_refused",
}];
