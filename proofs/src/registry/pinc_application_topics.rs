use super::{Axis::*, Property, Tier::*};

/// The crates this family's models cover.
pub(super) const CRATES: &str = "defra-pinc, defra-p2p-adapter, defra-node";

pub(super) const PROPERTIES: &[Property] = &[
    Property {
        family: "pinc application topics",
        name: "INV_OnlyListed / INV_NotAcceptedWhileRevoked / INV_OnlySubscribed / INV_QueueBounded / INV_ClosedHoldsNone / INV_ClosedReceiverEnds / INV_EndIsFinal: pinc accepts an application message only from a publisher it has not revoked, and the router queues it only for a subscription to its topic whose own allow-list names the publisher, into that subscription's bounded queue; a node that shut down holds no subscription, its shutdown signal lets a subscription the embedder still holds end once it is drained, and a subscription that ended closes its queue, refuses a late offer from a registry snapshot read before the shutdown and hands over nothing more",
        axis: Tla,
        anchor: "crates/surfaces/p2p-adapter/src/pinc_peer/application_topics.rs ApplicationTopics::subscribe, ApplicationTopics::publish, ApplicationTopics::route, deliver, offer, ApplicationTopicSubscription::recv, ApplicationTopicSubscription::try_recv, ApplicationTopics::close, close, Registration; crates/entry-points/defra-node/src/lib.rs Node::shutdown; crates/database/pinc/src/transport.rs PincTransport::deny_peer, PincTransport::publish_raw, PincTransport::subscribe_raw",
        model_ref: "MC_PincApplicationTopics_{Green,Red_NoRevocation,Red_NoAllowList,Red_NoSubscription,Red_UnboundedQueue,Red_CloseKeepsSubscribers,Red_CloseNeverSignals,Red_EndNotFinal}.cfg",
        tiers: &[Boundary],
        bound_by: "crates/surfaces/p2p-adapter/src/pinc_peer/application_topics_tests.rs a_publisher_off_the_allow_list_is_refused_and_counted, a_full_subscription_drops_further_messages_and_counts_them, concurrent_deliveries_each_reach_the_subscriber, closing_the_registry_ends_a_subscription_after_what_it_holds, a_message_queued_after_the_end_is_not_handed_over, a_parked_recv_ends_when_the_registry_closes, dropping_the_handle_leaves_the_registry; tools/integration-test/tests/testo/net/application_topics.rs a_peer_off_the_allow_list_is_refused_and_counted, a_held_subscription_ends_when_its_node_shuts_down",
    },
    Property {
        family: "pinc application topics",
        name: "wire_has_prefix / wire_recovers_name / wire_injective: every application topic is encoded under the fixed /defra-app/ namespace without collisions",
        axis: Lean,
        anchor: "crates/surfaces/p2p-adapter/src/pinc_peer/application_topics.rs wire_topic, application_topic, APPLICATION_TOPIC_PREFIX",
        model_ref: "ApplicationTopicName (lake build)",
        tiers: &[Boundary],
        bound_by: "crates/surfaces/p2p-adapter/src/pinc_peer/application_topics_tests.rs application_topics_are_namespaced_away_from_defradb_topics, empty_topic_segments_are_refused",
    },
];
