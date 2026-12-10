use super::{Axis::*, Property, Tier::*};

/// The crates this family's models cover.
pub(super) const CRATES: &str = "defra-pinc";

pub(super) const PROPERTIES: &[Property] = &[
    Property {
        // A peer's connection details name a path over a local link `link`
        // and a relayed path `relay`, both with no address, and any other
        // path `direct` with the peer's real address.
        family: "Pinc route path",
        name: "PincRoutePath.relayed_reports_relay / link_reports_link / relayed_has_no_address / direct_reports_its_address / shown_address_is_real / relay_only_when_relayed / link_only_over_a_link: a relayed path reports relay and a local link reports link, neither with an address, a direct one its address, and a shown address is never a synthetic one",
        axis: Lean,
        anchor: "crates/database/pinc/src/endpoint.rs route_path, Node::connection_info; crates/database/pinc/src/local_link/addr.rs LinkAddr::to_socket, LinkAddr::is_link",
        model_ref: "PincRoutePath (lake build)",
        tiers: &[Boundary],
        bound_by: "crates/database/pinc/src/endpoint.rs a_path_through_a_relay_reports_relay_and_no_address, a_path_over_a_local_link_reports_link_and_no_address",
    },
];
