use super::{Axis, Property, Tier};

pub(super) const CRATES: &str = "defra-http";
const ANCHOR: &str = "crates/surfaces/http/src/handlers/p2p/mod.rs PeerList, from_request";
const CASES: &str = "crates/surfaces/http/tests/integration/p2p_list_errors.rs malformed_peer_lists_do_not_dispatch, valid_peer_lists_reach_each_operation, peer_list_transport_rejections_stay_distinct";

pub(super) const PROPERTIES: &[Property] = &[
    Property {
        family: "HttpPeerLists",
        name: "dispatch / malformed / transport",
        axis: Axis::Lean,
        anchor: ANCHOR,
        model_ref: "HttpPeerLists.dispatch / HttpPeerLists.malformed / HttpPeerLists.transport",
        tiers: &[Tier::Contract],
        bound_by: CASES,
    },
    Property {
        family: "HttpPeerLists",
        name: "INV_PeerAdmission",
        axis: Axis::Tla,
        anchor: ANCHOR,
        model_ref:
            "MC_HttpPeerLists_{Green,Red_Drop,Red_Limit,Red_Media,Red_Shape,Red_Text,Red_Call}.cfg",
        tiers: &[Tier::Contract],
        bound_by: CASES,
    },
];
