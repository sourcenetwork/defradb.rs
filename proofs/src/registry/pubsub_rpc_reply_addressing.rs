use super::{Axis::*, Property, Tier::*};

/// The crates this family's models cover.
pub(super) const CRATES: &str = "p2p";

pub(super) const PROPERTIES: &[Property] = &[
    Property {
        family: "Pubsub RPC reply addressing",
        name: "INV_NoAnswerLost / INV_AllAnswered / LIVE_Done / LIVE_AllArrive: a peer answers a request on its publisher's reply topic, even when a relay handed it the request, so no answer is lost and the asker's wait ends with every answer, or at its deadline while some answer is still missing or on its way",
        axis: Tla,
        anchor: "crates/database/pinc/src/topics.rs Node::delivery; crates/database/p2p/src/sync/coordinator/event_handler/pubsub_raw.rs handle_gossip_raw_message; crates/database/p2p/src/kms/pubsub_transport.rs PubsubKeyTransport::send_request, PubsubKeyTransport::dispatch_incoming, PubsubKeyTransport::handle_request",
        model_ref: "MC_PubsubRpcReply_{Green,Red_AnswerRelay,Red_DeadlineCutsOff}.cfg",
        tiers: &[Boundary],
        bound_by: "crates/database/p2p/src/sync/coordinator/event_handler/mod.rs relayed_kms_request_reaches_the_handler_as_its_publisher; crates/database/p2p/src/kms/pubsub_transport.rs inbound_request_publishes_reply_on_caller_response_topic; crates/database/pinc/src/tests/topics.rs raw_topics_carry_a_request_and_its_answer_as_bytes",
    },
];
