use super::{Axis::*, Property, Tier::*};

/// The crates this family's models cover.
pub(super) const CRATES: &str = "defra-pinc, defra-p2p-adapter, defra-node";

pub(super) const PROPERTIES: &[Property] = &[
    Property {
        family: "pinc application topics",
        name: "INV_OnlyListed / INV_NotAcceptedWhileRevoked / INV_OnlySubscribed / INV_QueueBounded: an application message is accepted only from a publisher the subscription's allow-list names and pinc has not revoked, only for a subscriber, into a bounded queue",
        axis: Tla,
        anchor: "crates/surfaces/p2p-adapter/src/pinc_peer/application_topics.rs ApplicationTopics::subscribe, ApplicationTopics::publish, ApplicationTopics::route, deliver, ApplicationTopicSubscription::recv; crates/database/pinc/src/transport.rs PincTransport::deny_peer, PincTransport::publish_raw, PincTransport::subscribe_raw",
        model_ref: "MC_PincApplicationTopics_{Green,Red_NoRevocation,Red_NoAllowList,Red_NoSubscription,Red_UnboundedQueue}.cfg",
        tiers: &[Boundary],
        bound_by: "crates/surfaces/p2p-adapter/src/pinc_peer/application_topics_tests.rs a_publisher_off_the_allow_list_is_refused_and_counted, a_full_subscription_drops_further_messages_and_counts_them, concurrent_deliveries_each_reach_the_subscriber; tools/integration-test/tests/testo/net/application_topics.rs a_peer_off_the_allow_list_is_refused_and_counted",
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
