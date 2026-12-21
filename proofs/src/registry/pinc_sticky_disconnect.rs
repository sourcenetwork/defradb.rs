use super::{Axis::*, Property, Tier::*};

/// The crates this family's models cover.
pub(super) const CRATES: &str = "p2p";

pub(super) const PROPERTIES: &[Property] = &[
    Property {
        family: "pinc sticky disconnect",
        name: "INV_AnnouncedAfterAdmission / INV_SuccessAfterAdmission / INV_AnnouncementIsNotFailed: an explicit new dial is announced and returned only after its application response, and a later close does not undo that admission",
        axis: Tla,
        anchor: "crates/database/pinc/src/endpoint.rs Node::connection_checked; crates/database/pinc/src/admission_probe.rs confirm_serving",
        model_ref: "MC_PincExplicitAdmission_{Green,Red_EarlyAnnouncement,Red_GraceSucceeds,Red_LateClose}.cfg",
        tiers: &[Boundary],
        bound_by: "crates/database/pinc/src/tests/explicit_admission.rs an_explicit_dial_waits_for_a_real_application_reply, a_close_while_the_connected_event_waits_does_not_fail_the_admitted_dial, a_refused_explicit_dial_announces_no_connection, a_closed_probe_is_not_reported_as_an_admission_denial, a_malformed_probe_does_not_announce_a_connection, an_unsupported_probe_version_does_not_announce_a_connection",
    },
    Property {
        family: "pinc sticky disconnect",
        name: "confirmation_requires_response / elapsed_time_does_not_confirm / unsupported_version_does_not_confirm / held_link_closes_only_on_refusal / held_link_survives_a_timeout / held_link_survives_a_response: neither a deadline nor an invalid reply confirms admission, and only a refusal closes a held link",
        axis: Lean,
        anchor: "crates/database/pinc/src/admission_probe.rs confirm_serving; crates/database/pinc/src/endpoint.rs Node::connection_checked",
        model_ref: "PincExplicitAdmission (lake build)",
        tiers: &[Boundary],
        bound_by: "crates/database/pinc/src/tests/explicit_admission.rs an_explicit_dial_waits_for_a_real_application_reply, a_malformed_probe_does_not_announce_a_connection, an_unsupported_probe_version_does_not_announce_a_connection, a_refused_probe_on_a_held_link_closes_it, a_failed_probe_on_a_held_link_keeps_it",
    },
    Property {
        family: "pinc sticky disconnect",
        name: "INV_OperatorOwnsRevocation / INV_DisconnectBound: disconnects, explicit reconnects and disconnect eviction never change operator revocations",
        axis: Tla,
        anchor: "crates/database/pinc/src/endpoint.rs Node::hang_up, handle, allow, deny",
        model_ref: "MC_PincRevocationIsolation_{Green,Red_DisconnectRevokes,Red_ConnectLifts,Red_EvictionLifts}.cfg",
        tiers: &[Boundary],
        bound_by: "crates/database/pinc/src/tests/revocation.rs a_disconnect_is_not_an_operator_revocation, an_explicit_connect_cannot_lift_a_denial_in_either_operation_order, disconnect_eviction_preserves_operator_denials, disconnects_do_not_consume_operator_revocation_capacity; tools/integration-test/tests/testo/net/pinc_revocation.rs a_connect_after_disconnect_then_deny_keeps_the_denial, a_connect_after_deny_then_disconnect_keeps_the_denial",
    },
    Property {
        family: "pinc sticky disconnect",
        name: "disconnect_preserves_revocations / connect_preserves_revocations / deny_then_disconnect_then_connect_stays_barred / disconnect_then_deny_then_connect_stays_barred: disconnect state cannot alias the operator bar",
        axis: Lean,
        anchor: "crates/database/pinc/src/endpoint.rs Node::hang_up, handle, allow, deny",
        model_ref: "PincRevocationIsolation (lake build)",
        tiers: &[Boundary],
        bound_by: "crates/database/pinc/src/tests/revocation.rs a_disconnect_is_not_an_operator_revocation, an_explicit_connect_cannot_lift_a_denial_in_either_operation_order, disconnect_eviction_preserves_operator_denials",
    },
    Property {
        family: "pinc sticky disconnect",
        name: "INV_BlockedNeverLinked / INV_QuietNeverDialsOut / INV_DropQuietsNothing / INV_ExplicitConnectWins / INV_LateDialRefused / INV_NoStaleCache / INV_HangUpTellsPeer / INV_StaleCloseNeverRequiets: no link stands between a node and a peer it disconnected, the peer hung up on never dials it back, only a deliberate hang-up quiets anyone, every explicit connect from the node that disconnected gets through, a dial decided before a disconnect never lands after it, pinc keeps no remembered allow the gate would now refuse, a peer hung up on over a live link always learns of it, and the close of a link the peer has since replaced never quiets it again",
        axis: Tla,
        anchor: "crates/database/pinc/src/disconnect_gate.rs DisconnectGate::block, quiet, lift, clear_quiet, admits, may_dial, PincAdmission::admit; crates/database/pinc/src/endpoint.rs Node::hang_up, accept_loop, hung_up_on, has_newer_link, CLOSE_DISCONNECTED; crates/database/pinc/src/serve.rs Node::serve_connection; crates/database/pinc/src/transport.rs PincTransport::dial_explicit",
        model_ref: "MC_PincStickyDisconnect_{Green_Two,Green_Three,Red_InboundAdmitted,Red_NoCloseCode,Red_NoCacheDrop,Red_NoCacheDropInbound,Red_QuietRefusesInbound,Red_DropQuiets,Red_NoLift,Red_StaleCloseQuiets}.cfg",
        tiers: &[Boundary],
        bound_by: "crates/database/pinc/src/tests/sticky_disconnect.rs the_disconnected_peer_cannot_connect_back, a_plain_dial_does_not_lift_a_disconnect, an_explicit_dial_lifts_the_disconnect_on_both_sides, peer_exchange_dials_neither_side_back, the_peer_hung_up_on_keeps_away_from_a_restarted_node, a_dropped_link_quiets_nothing",
    },
    Property {
        family: "pinc sticky disconnect",
        name: "DisconnectGate.fifo_bounded / insert_evicts_only_over_capacity / evicts_nothing_when_at_capacity / insert_evicted_is_oldest_live / stale_pop_keeps_live / insert_evicted_left / insert_contains / insert_present_noop / remove_not_contains / forget_by_peer_drops_live: each disconnect set holds at most its cap of live peers and twice that in its queue, evicts a peer only once its live peers pass the cap (a removed peer's stale entry never pushes a live one out), evicts the oldest live peer and reports exactly that peer, holds a peer from its insert until its remove, and a pop by peer alone would drop a re-inserted one",
        axis: Lean,
        anchor: "crates/database/pinc/src/disconnect_gate.rs PeerFifo::insert, remove, contains, Insert, MAX_GATED_PEERS",
        model_ref: "DisconnectGate (lake build)",
        tiers: &[Contract],
        bound_by: "crates/database/pinc/src/tests/sticky_disconnect.rs a_full_gate_evicts_its_oldest_peer_and_counts_it, a_stale_entry_never_evicts_a_live_peer, the_queue_stays_bounded_under_churn",
    },
];
