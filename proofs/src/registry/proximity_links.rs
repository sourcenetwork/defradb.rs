use super::{Axis::*, Property, Tier::*};

/// The crates this family's models cover.
pub(super) const CRATES: &str = "defra-pinc";

pub(super) const PROPERTIES: &[Property] = &[
    Property {
        family: "Proximity links",
        name: "INV_Cap / INV_AdmittedOnly / INV_OneOutboundPerPeer / INV_OneReadyPerPeer / INV_NoLiar / INV_ShutUntilLost / INV_NoMisdelivery / INV_PathKept / LIVE_CandidateOpens: at most max_links links, asked for only to admitted nodes, one per node, a lying device shut until it is lost whatever it says next, every packet to its own node's link, every working link at its node's home address, and a waiting device opened once there is room",
        axis: Tla,
        anchor: "crates/database/pinc/src/local_link/table.rs LinkTable::discovered, LinkTable::pump, LinkTable::opened, LinkTable::claimed, LinkTable::proved, LinkTable::go_home, LinkTable::closed, LinkTable::route; crates/database/pinc/src/local_link/bridge.rs Node::run_links, Node::link_proved; crates/database/pinc/src/local_link/io.rs RoutedIo",
        model_ref: "MC_ProximityLinkTable_{Green,Red_NoCap,Red_NoAdmit,Red_NoDedup,Red_NoTieBreak,Red_NoMismatch,Red_NoGen,Red_NoRecheck,Red_NoHome,Red_NoKeepShut}.cfg",
        tiers: &[Boundary],
        bound_by: "crates/database/pinc/src/local_link/table.rs tests; crates/database/pinc/src/tests/local_link.rs nodes_in_range_prove_each_other_and_talk_over_the_link, a_link_cut_by_the_radio_is_reported_down_and_the_next_link_carries_on",
    },
    Property {
        family: "Proximity links",
        name: "decode_encode / decode_frames / decode_append / rest_bounded: a link's frames come back whole and in order however the bytes are cut, and a partial frame holds at most one frame's bytes",
        axis: Lean,
        anchor: "crates/database/pinc/src/local_link/frame.rs encode_frame, Deframer::push",
        model_ref: "ProximityLink.decode_encode / ProximityLink.decode_frames / ProximityLink.decode_append / ProximityLink.rest_bounded",
        tiers: &[Contract],
        bound_by: "crates/database/pinc/src/local_link/frame.rs pieces_cut_anywhere_decode_as_the_whole, frames_written_in_a_row_come_back_as_the_same_bodies",
    },
    Property {
        family: "Proximity links",
        name: "v4_roundtrip / v4_injective / v4_local_relay / v6_roundtrip / v6_injective: a link's address names its slot and generation alone, and pinc reads it as its host's own relay path",
        axis: Lean,
        anchor: "crates/database/pinc/src/local_link/addr.rs LinkAddr::to_socket, LinkAddr::from_socket",
        model_ref: "ProximityLink.v4_roundtrip / ProximityLink.v4_injective / ProximityLink.v4_local_relay / ProximityLink.v6_roundtrip / ProximityLink.v6_injective",
        tiers: &[Contract],
        bound_by: "crates/database/pinc/src/local_link/addr.rs a_slot_and_generation_come_back_from_their_address, pinc_reads_a_link_address_as_its_hosts_own_relay_path",
    },
    Property {
        family: "Proximity links",
        name: "keep_agrees: of two links between two nodes, both keep the same one",
        axis: Lean,
        anchor: "crates/database/pinc/src/local_link/table.rs keeps_own_link, LinkTable::proved",
        model_ref: "ProximityLink.keep_agrees",
        tiers: &[Contract],
        bound_by: "crates/database/pinc/src/local_link/table.rs of_two_links_between_two_nodes_the_lower_ids_link_is_kept",
    },
    Property {
        family: "Proximity links",
        name: "INV_ResumeWithRoom / INV_OneWake / LIVE_AllDelivered: a link refused for want of room is always resumed once the node has room, even when the endpoint drained everything between the host's check and its pause, and never before",
        axis: Tla,
        anchor: "crates/database/pinc/src/local_link/host.rs LocalLinks::received, LocalLinks::wake, Shared::woken, Shared::unpause; crates/database/pinc/src/local_link/bridge.rs Node::run_links",
        model_ref: "MC_ProximityLinkPause_{Green,Red_NoWake,Red_ClearAfter,Red_NoGate}.cfg",
        tiers: &[Boundary],
        bound_by: "crates/database/pinc/src/local_link/host.rs a_refused_link_wakes_the_endpoint_once_until_it_looks_again, paused_links_resume_once_the_bytes_waiting_are_down_to_half",
    },
    Property {
        family: "Proximity links",
        name: "INV_SameHandshake / INV_OpenerReadyAfterPeer: a device relaying between nodes, replaying every hello and proof it sees, never gets a link ready to a peer that does not hold the same handshake, and an opener's link is ready only once its peer checked the opener too",
        axis: Tla,
        anchor: "crates/database/pinc/src/local_link/proof.rs Handshake::transcript, Handshake::prove, Handshake::check; crates/database/pinc/src/local_link/bridge.rs LinkBridge::hello, LinkBridge::prove, Node::link_bytes, Node::link_proved; crates/database/pinc/src/local_link/table.rs LinkTable::claimed",
        model_ref: "MC_ProximityLinkHandshake_{Green,Red_NoTranscript,Red_NoOrder,Red_NoHint}.cfg",
        tiers: &[Boundary],
        bound_by: "crates/database/pinc/src/local_link/proof.rs a_proof_relayed_from_another_link_fails, a_proof_made_as_one_side_never_checks_as_the_other; crates/database/pinc/src/local_link/table.rs a_hello_naming_this_node_or_another_than_asked_for_shuts_the_device; crates/database/pinc/src/tests/local_link.rs nodes_in_range_prove_each_other_and_talk_over_the_link",
    },
];
