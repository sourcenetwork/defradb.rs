use super::{Axis::*, Property, Tier::*};

/// The crates this family's models cover.
pub(super) const CRATES: &str = "p2p, defra-p2p-adapter, defra-node";

pub(super) const PROPERTIES: &[Property] = &[
    Property {
        family: "pinc application topics",
        name: "INV_RevokedNotDelivered / INV_OnlySubscribed / INV_PublisherAttributed: application messages reach only subscribers, never a revoked publisher's message, and keep their publisher",
        axis: Tla,
        anchor: "crates/surfaces/p2p-adapter/src/pinc_peer/application_topics.rs ApplicationTopics::subscribe, ApplicationTopics::publish, ApplicationTopics::route, deliver_application_message; crates/database/p2p/src/pinc/transport.rs PincTransport::is_peer_revoked, PincTransport::publish_raw, PincTransport::subscribe_raw",
        model_ref: "MC_PincApplicationTopics_{Green,Red_NoRevocation,Red_NoSubscription}.cfg",
        tiers: &[Boundary],
        bound_by: "crates/surfaces/p2p-adapter/src/pinc_peer/application_topics.rs routing_attributes_messages_and_drops_revoked_publishers; tools/integration-test/tests/testo/net/application_topics.rs application_topics_publish_subscribe_attribute_and_bound_payloads",
    },
    Property {
        family: "pinc application topics",
        name: "wire_has_prefix / wire_recovers_name / wire_injective: every application topic is encoded under the fixed /defra-app/ namespace without collisions",
        axis: Lean,
        anchor: "crates/surfaces/p2p-adapter/src/pinc_peer/application_topics.rs wire_topic, application_topic, APPLICATION_TOPIC_PREFIX",
        model_ref: "ApplicationTopicName (lake build)",
        tiers: &[Boundary],
        bound_by: "crates/surfaces/p2p-adapter/src/pinc_peer/application_topics.rs application_topics_are_namespaced_away_from_defradb_topics, empty_topic_segments_are_refused",
    },
];
