use super::{Axis::*, Property, Tier::*};

/// The crates this family's models cover.
pub(super) const CRATES: &str = "p2p";

pub(super) const PROPERTIES: &[Property] = &[
    Property {
        family: "pinc sticky disconnect",
        name: "INV_BlockedNeverLinked / INV_QuietNeverDialsOut / INV_DropQuietsNothing / INV_ExplicitConnectWins / INV_LateDialRefused / INV_NoStaleCache / INV_HangUpTellsPeer / INV_StaleCloseNeverRequiets: no link stands between a node and a peer it disconnected, the peer hung up on never dials it back, only a deliberate hang-up quiets anyone, every explicit connect from the node that disconnected gets through, a dial decided before a disconnect never lands after it, pinc keeps no remembered allow the gate would now refuse, a peer hung up on over a live link always learns of it, and the close of a link the peer has since replaced never quiets it again",
        axis: Tla,
        anchor: "crates/database/p2p/src/pinc/disconnect_gate.rs DisconnectGate::block, quiet, lift, clear_quiet, admits, may_dial, PincAdmission::admit; crates/database/p2p/src/pinc/endpoint.rs Node::hang_up, accept_loop, hung_up_on, has_newer_link, CLOSE_DISCONNECTED; crates/database/p2p/src/pinc/serve.rs Node::serve_connection; crates/database/p2p/src/pinc/transport.rs PincTransport::dial_explicit",
        model_ref: "MC_PincStickyDisconnect_{Green_Two,Green_Three,Red_InboundAdmitted,Red_NoCloseCode,Red_NoCacheDrop,Red_NoCacheDropInbound,Red_QuietRefusesInbound,Red_DropQuiets,Red_NoLift,Red_StaleCloseQuiets}.cfg",
        tiers: &[Boundary],
        bound_by: "crates/database/p2p/src/pinc/tests/sticky_disconnect.rs the_disconnected_peer_cannot_connect_back, a_plain_dial_does_not_lift_a_disconnect, an_explicit_dial_lifts_the_disconnect_on_both_sides, peer_exchange_dials_neither_side_back, the_peer_hung_up_on_keeps_away_from_a_restarted_node, a_dropped_link_quiets_nothing",
    },
    Property {
        family: "pinc sticky disconnect",
        name: "DisconnectGate.fifo_bounded / insert_evicts_only_over_capacity / evicts_nothing_when_at_capacity / insert_evicted_is_oldest_live / stale_pop_keeps_live / insert_evicted_left / insert_contains / insert_present_noop / remove_not_contains / forget_by_peer_drops_live: each disconnect set holds at most its cap of live peers and twice that in its queue, evicts a peer only once its live peers pass the cap (a removed peer's stale entry never pushes a live one out), evicts the oldest live peer and reports exactly that peer, holds a peer from its insert until its remove, and a pop by peer alone would drop a re-inserted one",
        axis: Lean,
        anchor: "crates/database/p2p/src/pinc/disconnect_gate.rs PeerFifo::insert, remove, contains, Insert, MAX_GATED_PEERS",
        model_ref: "DisconnectGate (lake build)",
        tiers: &[Contract],
        bound_by: "crates/database/p2p/src/pinc/tests/sticky_disconnect.rs a_full_gate_evicts_its_oldest_peer_and_counts_it, a_stale_entry_never_evicts_a_live_peer, the_queue_stays_bounded_under_churn",
    },
];
