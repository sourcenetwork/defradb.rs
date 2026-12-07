use super::{Axis::*, Property, Tier::*};

/// The crates this family's models cover.
pub(super) const CRATES: &str = "p2p";

pub(super) const PROPERTIES: &[Property] = &[
    Property {
        family: "Gossip announcement audience",
        name: "INV_GoAudience / LIVE_Announced / LIVE_ChunkReaches: a write committed with no peer subscribed is announced at once and never published again, so it reaches only peers subscribed at its commit, as Go's SendUpdate; every write is announced; a peer subscribed to a chunked collection gets the chunks of a write it was subscribed for",
        axis: Tla,
        anchor: "crates/database/p2p/src/sync/coordinator/broadcast.rs broadcast_local_update_with_creator; crates/database/p2p/src/sync/peer_state/tracker/operations.rs has_subscriber; crates/database/p2p/src/sync/broadcast_coalescer.rs BroadcastCoalescer::run; crates/database/p2p/src/sync/broadcaster.rs broadcast_update, classify_publishes; crates/database/db/src/merge/broadcast_mutator/broadcast.rs broadcast_with_creator; crates/surfaces/p2p-adapter/src/lib.rs with_chunk_collections; crates/surfaces/p2p-adapter/src/pinc.rs add_collections, remove_collections",
        model_ref: "MC_AnnounceAudience_{Green,Red_HoldWhenAlone,Red_AloneMeansDisconnected,Red_RetryWhileConnected,Red_NoChunkTopic}.cfg",
        tiers: &[Boundary],
        bound_by: "tools/integration-test/tests/testo/chunk/replicate_subscription.rs a_subscription_to_the_parent_carries_its_chunks, removing_the_parent_subscription_stops_its_chunks; crates/database/p2p/src/sync/coordinator/broadcast_pool_tests.rs a_write_with_no_peer_connected_is_not_held_for_a_peer_that_joins, a_write_with_no_peer_subscribed_is_not_held_for_a_peer_that_subscribes; crates/database/p2p/src/sync/broadcaster.rs a_collection_topic_with_no_peer_is_reported_as_a_no_topic_peer, a_document_topic_with_no_peer_is_reported_as_a_no_topic_peer, no_peer_on_either_topic_reports_no_subscribers; crates/database/db/tests/merge/broadcast_mutator_broadcast.rs a_write_that_finds_no_subscriber_is_not_published_again, a_write_whose_document_topic_alone_has_no_peer_is_a_success, a_write_whose_collection_topic_alone_has_no_peer_is_a_success",
    },
];
