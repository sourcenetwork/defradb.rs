use super::{Axis::*, Property, Tier::*};

/// The crates this family's models cover.
pub(super) const CRATES: &str = "defra-pinc";

pub(super) const PROPERTIES: &[Property] = &[
    Property {
        // A peer's connection details name a relayed path `relay` with no
        // address, and any other path `direct` with the peer's real address.
        family: "Pinc route path",
        name: "PincRoutePath.relayed_reports_relay / relayed_has_no_address / direct_reports_its_address / shown_address_is_real / relay_only_when_relayed: a relayed path reports relay and no address, a direct one its address, and a shown address is never the relay's synthetic one",
        axis: Lean,
        anchor: "crates/database/pinc/src/endpoint.rs route_path, Node::connection_info",
        model_ref: "PincRoutePath (lake build)",
        tiers: &[Boundary],
        bound_by: "crates/database/pinc/src/endpoint.rs a_path_through_a_relay_reports_relay_and_no_address",
    },
];
