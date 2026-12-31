use super::{Axis::*, Property, Tier::*};

/// The crates this family's models cover.
pub(super) const CRATES: &str = "defra-pinc";

pub(super) const PROPERTIES: &[Property] = &[
    Property {
        // Two silent dials flip a peer's socket to the spare port, and a spare port it dials from
        // is not the port another node keeps for it.
        family: "dial port",
        name: "DialPort Liveness and INV_OtherPeer, INV_NoSpareInBook: after two silent dials a peer's socket flips to the spare port and the link returns whenever one port works for good, another peer's link keeps its socket, and a port seen on an inbound connection is kept only as the listening port the record names",
        axis: Tla,
        anchor: "crates/database/pinc/src/endpoint.rs Node::connection_checked, Node::dial_missed, Node::dial_answered; crates/database/pinc/src/udp_ports.rs PortMap; crates/database/pinc/src/local_link/io.rs RoutedIo::send; crates/database/pinc/src/serve.rs Node::keep_seen_address; crates/database/pinc/src/seen_addr.rs lasting; crates/database/pinc/src/exchange.rs share_peers, learn_peers",
        model_ref: "MC_DialPort_{Green,Red_NoFlip,Red_ListeningOnly,Red_MovesOther,Red_KeepsSpare}.cfg",
        tiers: &[Boundary],
        bound_by: "crates/database/pinc/src/tests/dial_port.rs a_node_gets_out_of_a_dead_flow_without_moving_a_third_peer, a_peer_that_restarts_from_its_spare_port_is_still_dialed_by_id, a_third_node_is_never_told_a_spare_port, a_spare_port_told_before_the_record_serves_one_dial_and_is_not_kept",
    },
];
