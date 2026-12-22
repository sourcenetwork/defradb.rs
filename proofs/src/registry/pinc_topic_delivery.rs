use super::{Axis::*, Property, Tier::*};

/// The crates this family's models cover.
pub(super) const CRATES: &str = "p2p";

pub(super) const PROPERTIES: &[Property] = &[
    Property {
        family: "pinc topic delivery",
        name: "DirectTopicEnvelope.round_trip / encoding_injective / envelope_fits: the canonical CBOR field map preserves both fields and every bounded topic and payload fits the direct stream",
        axis: Lean,
        anchor: "crates/database/pinc/src/topics.rs DirectTopicMessage, Node::publish; crates/database/pinc/src/serve.rs Node::dispatch; crates/database/pinc/src/services.rs MAX_TOPIC_NAME, MAX_DIRECT_TOPIC_MESSAGE, MAX_TOPIC_MESSAGE",
        model_ref: "DirectTopicEnvelope (lake build)",
        tiers: &[Boundary],
        bound_by: "crates/database/pinc/src/tests/topics.rs a_full_topic_payload_and_topic_fit_the_direct_envelope; crates/database/pinc/src/tests/inbound_admission.rs a_direct_topic_payload_over_the_topic_limit_is_stopped",
    },
    Property {
        // A pinc hub pushes a topic's messages to every member; the endpoint
        // hands one to the engine only while it holds a peer session, marks a
        // raw topic before joining it, and reports JOINED from pinc's
        // neighbours, the members it holds a session with. Every publish
        // holds its topic joined for gossipsub's fanout time, so the engine
        // hears who joins a topic it only publishes to; an unsubscribe leaves
        // at once and ends the hold.
        family: "pinc topic delivery",
        name: "INV_NoDeliveryOffMesh / INV_RawNeverDecoded / INV_JoinedOnlyLinkedMembers / INV_EngineKeepsItsTopic / INV_OnlyEngineTopics / INV_HeldIsJoined / LIVE_InflightDrains / LIVE_Delivered: only a node on the mesh gets a message, a raw topic is never decoded, JOINED names a linked member, an ended hold never takes the engine off its topic, the engine gets messages only of topics it is subscribed to and JOINED only of those or held ones, a held topic stays joined, every in-flight message is eventually handled under fairness, and a direct message reaches the engine of a node that stays subscribed and on the mesh while it is in flight",
        axis: Tla,
        anchor: "crates/database/pinc/src/topics.rs Node::subscribe, Node::unsubscribe, Node::leave, Node::publish, Node::publish_directly, Node::hold_fanout, Node::expire_fanout, Node::topic_events, Node::delivery; crates/database/pinc/src/serve.rs Node::dispatch; crates/database/pinc/src/endpoint.rs Node::connected, Node::disconnected, Node::sweep_loop",
        model_ref: "MC_PincTopicDelivery_{Green,Green_Raw,Green_Hubless,Green_HublessRaw,Red_NoGate,Red_RawLate,Red_NoSessionFilter,Red_NoOwnerCheck,Red_NoHoldEnd,Red_NoEngineFilter,Red_DirectReachesUnsubscribed,Red_NoDelivery}.cfg",
        tiers: &[Boundary],
        bound_by: "crates/database/pinc/src/tests/topics.rs connected_subscribers_see_each_other_join_and_leave, a_publisher_that_never_subscribed_sees_subscribers_join_and_leave, a_node_with_no_peer_takes_no_head_hint, raw_topics_carry_a_request_and_its_answer_as_bytes, a_direct_connection_carries_a_head_hint_without_a_hub, a_direct_connection_carries_raw_kms_messages_without_a_hub, a_hubless_publish_with_no_peer_is_not_a_failure, a_direct_connection_ignores_a_topic_its_peer_did_not_subscribe_to, a_direct_connection_ignores_a_raw_topic_its_peer_did_not_subscribe_to, a_full_topic_payload_and_topic_fit_the_direct_envelope, a_raw_publish_of_one_whole_topic_message_is_delivered_without_a_hub",
    },
];
