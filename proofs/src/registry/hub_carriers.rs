use super::{Axis::*, Property, Tier::*};

/// The crates this family's models cover.
pub(super) const CRATES: &str = "pinc, cli";

pub(super) const PROPERTIES: &[Property] = &[
    Property {
        // The accept loop takes one connection at a time per listener, ends
        // on `edge.closing()`, and every stream it takes ends either as a
        // carrier slot or closed: never past the relay's tables, never after
        // the stop, never lost. A listener's kind (WebSocket or plain TCP) is
        // a frame of the stream it takes, not another rule: both go through
        // the same loop and the same tables.
        family: "hub carriers",
        name: "INV_CarriersBounded / INV_HandshakingBounded / INV_NoAcceptAfterStop / INV_Accounted / LIVE_HandshakesFinish: a hub's carrier accept loop never exceeds the relay's carrier and handshake tables, takes nothing after the edge begins closing, loses no connection it took, and finishes the handshakes it starts",
        axis: Tla,
        anchor: "crates/database/pinc/src/hub_carrier.rs accept_until; crates/database/pinc/src/hub_carrier.rs Serves; crates/database/pinc/src/hub_carrier.rs HubCarriers; crates/database/pinc/src/hub.rs spawn_hub",
        model_ref: "MC_HubCarrierAccept_{Green,Red_CarrierOverflow,Red_HandshakeOverflow,Red_AcceptAfterStop,Red_LostConnection}.cfg",
        tiers: &[Boundary],
        bound_by: "tools/integration-test/tests/testo/net/pinc_ws_carrier.rs a_hub_with_ws_serves_its_carrier_and_its_members_replicate_through_it, a_dead_carrier_ticket_carries_no_document, a_wss_hub_with_its_certificate_trusted_replicates_a_document; tools/integration-test/tests/testo/net/pinc_tcp_carrier.rs a_node_with_only_a_tcp_hub_ticket_replicates_through_it, a_dead_tcp_ticket_carries_nothing; crates/database/pinc/src/tests/ws_carrier.rs a_node_naming_only_a_carrier_ticket_joins_through_it, members_of_a_carrier_only_hub_reach_each_other_by_id, a_dead_carrier_ticket_never_joins; crates/database/pinc/src/tests/tcp_carrier.rs a_node_naming_only_a_tcp_ticket_joins_through_it, members_of_a_tcp_only_hub_reach_each_other_by_id, a_dead_tcp_ticket_never_joins; crates/entry-points/cli/tests/integration/hub.rs a_tcp_listener_prints_its_ticket_and_turns_on_the_relay",
    },
    Property {
        // The ticket codec: one address per ticket, a scheme names exactly one
        // address field, and an unknown scheme is refused rather than
        // defaulted to UDP.
        family: "hub carriers",
        name: "HubTicket.read_print / scheme_is_one_field / empty_refused / unknown_scheme_refused: a hub ticket round-trips to the same field and address, each of the four schemes names exactly one address field, and a ticket with no address or an unknown scheme is refused",
        axis: Lean,
        anchor: "crates/database/pinc/src/hub_ticket.rs HubAddress::parse; crates/database/pinc/src/hub_ticket.rs hubs",
        model_ref: "HubTicket.read_print, HubTicket.scheme_is_one_field, HubTicket.empty_refused, HubTicket.unknown_scheme_refused",
        tiers: &[Contract],
        bound_by: "crates/database/pinc/src/hub_ticket.rs tests::each_scheme_sets_exactly_one_address_field, tests::an_unknown_scheme_is_refused_with_its_text, tests::a_ticket_names_one_address, tests::an_address_that_is_not_ip_port_is_refused; crates/database/pinc/src/tests/ws_carrier.rs a_carrier_ticket_names_a_listener_that_answers_a_websocket_upgrade; crates/database/pinc/src/tests/tcp_carrier.rs a_tcp_carrier_ticket_names_a_listener_that_takes_a_tcp_carrier",
    },
];
