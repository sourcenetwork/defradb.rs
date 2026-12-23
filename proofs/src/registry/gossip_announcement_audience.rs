use super::{Axis::*, Property, Tier::*};

/// The crates this family's models cover.
pub(super) const CRATES: &str = "p2p, defra-pinc";

pub(super) const PROPERTIES: &[Property] = &[
    Property {
        family: "Gossip announcement audience",
        name: "INV_GoAudience / INV_NoPeerlessPublish / LIVE_Announced / LIVE_ChunkReaches: a write committed with no peer connected returns NoSubscribers without calling the broadcaster; a write with no peer subscribed is announced at once and never published again, so it reaches only peers subscribed at its commit, as Go's SendUpdate; every write is announced; a peer subscribed to a chunked collection gets the chunks of a write it was subscribed for",
        axis: Tla,
        anchor: "crates/database/p2p/src/sync/coordinator/broadcast.rs has_connected_peers, broadcast_local_update_with_creator; crates/database/p2p/src/sync/peer_state/tracker/operations.rs has_connected_peers, has_subscriber; crates/database/p2p/src/sync/broadcast_coalescer.rs BroadcastCoalescer::run; crates/database/p2p/src/sync/broadcaster.rs broadcast_update_with_policy, classify_collection_only_publish, classify_publishes; crates/database/db/src/merge/broadcast_mutator/broadcast.rs broadcast_with_creator; crates/surfaces/p2p-adapter/src/lib.rs with_chunk_collections; crates/surfaces/p2p-adapter/src/pinc.rs add_collections, remove_collections",
        model_ref: "MC_AnnounceAudience_{Green,Red_PublishWhenPeerless,Red_HoldWhenAlone,Red_AloneMeansDisconnected,Red_RetryWhileConnected,Red_NoChunkTopic}.cfg",
        tiers: &[Boundary],
        bound_by: "tools/integration-test/tests/testo/chunk/replicate_subscription.rs a_subscription_to_the_parent_carries_its_chunks, removing_the_parent_subscription_stops_its_chunks; crates/database/p2p/src/sync/coordinator/broadcast_tests.rs peerless_broadcast_skips_signing_and_publishing, peer_disconnect_during_coalescing_window_skips_publish; crates/database/p2p/src/sync/coordinator/broadcast_pool_tests.rs a_write_with_no_peer_connected_is_not_held_for_a_peer_that_joins, a_write_with_no_peer_subscribed_is_not_held_for_a_peer_that_subscribes; crates/database/p2p/src/sync/broadcaster.rs a_collection_topic_with_no_peer_is_reported_as_a_no_topic_peer, a_document_topic_with_no_peer_is_reported_as_a_no_topic_peer, no_peer_on_either_topic_reports_no_subscribers; crates/database/db/tests/merge/broadcast_mutator_broadcast.rs a_write_that_finds_no_subscriber_is_not_published_again, a_write_whose_document_topic_alone_has_no_peer_is_a_success, a_write_whose_collection_topic_alone_has_no_peer_is_a_success",
    },
    Property {
        family: "Gossip announcement audience",
        name: "BroadcastTopics.checkMaxTopics_iff / fanoutLimit_le_ceiling / fanoutLimit_le_quarter / fanoutLimit_ge_one / dual_preserves_topicsFull_left / dual_preserves_topicsFull_right / dual_noSubscribers_iff / coalesced_preserves_topicsFull: topic-limit validation, fanout hold scaling, TopicsFull classification and coalesced error round-trip preserve their contracts",
        axis: Lean,
        anchor: "crates/database/pinc/src/config.rs PincEndpointConfig::check_max_topics; crates/database/pinc/src/topics.rs fanout_limit; crates/database/p2p/src/sync/broadcaster.rs classify_collection_only_publish, classify_publishes; crates/database/p2p/src/sync/broadcast_coalescer.rs CoalescedError",
        model_ref: "BroadcastTopics (lake build)",
        tiers: &[Boundary],
        bound_by: "crates/database/pinc/src/tests/topics.rs invalid_max_topics_is_refused, topics_full_is_classified_and_counted, fanout_holds_leave_room_for_subscriptions_under_small_max_topics, subscribed_publishes_do_not_consume_the_fanout_budget, publish_then_subscribe_does_not_consume_the_fanout_budget; crates/database/pinc/src/topics.rs fanout_limit_scales_with_max_topics_and_caps_at_max_fanout; crates/database/p2p/src/sync/broadcaster.rs classify_collection_only_publish_handles_success_no_peer_topics_full_and_error, topics_full_on_either_topic_survives_as_typed_error; crates/database/p2p/src/sync/broadcast_coalescer.rs coalesced_topics_full_error_survives_for_leader_and_followers; crates/database/p2p/src/sync/coordinator/broadcast_tests.rs connected_peers_error_during_coalescing_window_keeps_its_type",
    },
    Property {
        family: "Gossip announcement audience",
        name: "INV_Conservation / INV_PerCategoryConservation / INV_AtMostOneEmitPerWindow / INV_CategoryIsolation: concurrent broadcast failure-gate CAS admission conserves every failure, emits at most one summary per window, and isolates expected from unexpected failure windows",
        axis: Tla,
        anchor: "crates/database/p2p/src/sync/coordinator/failure_gate.rs BroadcastFailureGate::admit, BroadcastFailureGates::admit; crates/database/db/src/merge/broadcast_mutator/broadcast.rs log_broadcast_failure",
        model_ref: "MC_BroadcastFailureGate_{Green,Red_NoCas,Red_SharedGate}.cfg",
        tiers: &[Boundary],
        bound_by: "crates/database/p2p/src/sync/coordinator/failure_gate.rs gate_emits_first_suppresses_inside_window_and_reports_count_after_window, expected_window_never_suppresses_unexpected_failures, separate_coordinators_have_independent_gates",
    },
    Property {
        family: "Gossip announcement audience",
        name: "BroadcastFailureGate.admitStep_emits_when_due / admitStep_suppresses_inside_window / admitStep_conserves_failures / admitCategory_expected_leaves_unexpected / admitCategory_unexpected_leaves_expected: gate state transitions conserve failures and keep expected and unexpected gates disjoint",
        axis: Lean,
        anchor: "crates/database/p2p/src/sync/coordinator/failure_gate.rs BroadcastFailureGate::admit, BroadcastFailureGates::admit",
        model_ref: "BroadcastFailureGate (lake build)",
        tiers: &[Boundary],
        bound_by: "crates/database/p2p/src/sync/coordinator/failure_gate.rs gate_emits_first_suppresses_inside_window_and_reports_count_after_window, expected_window_never_suppresses_unexpected_failures",
    },
];
