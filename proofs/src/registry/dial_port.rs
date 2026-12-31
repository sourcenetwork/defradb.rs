use super::{Axis::*, Property, Tier::*};

/// The crates this family's models cover.
pub(super) const CRATES: &str = "defra-pinc";

pub(super) const PROPERTIES: &[Property] = &[
    Property {
        // Two silent dials flip a peer's socket to the spare port.
        family: "dial port",
        name: "DialPort Liveness and INV_OtherPeer: after two silent dials a peer's socket flips to the spare port and the link returns whenever one port works for good, and another peer's link keeps its socket",
        axis: Tla,
        anchor: "crates/database/pinc/src/endpoint.rs Node::connection_checked, Node::dial_missed, Node::dial_answered; crates/database/pinc/src/udp_ports.rs PortMap; crates/database/pinc/src/local_link/io.rs RoutedIo::send",
        model_ref: "MC_DialPort_{Green,Red_NoFlip,Red_ListeningOnly,Red_MovesOther}.cfg",
        tiers: &[Boundary],
        bound_by: "crates/database/pinc/src/tests/dial_port.rs a_node_gets_out_of_a_dead_flow_without_moving_a_third_peer",
    },
];
