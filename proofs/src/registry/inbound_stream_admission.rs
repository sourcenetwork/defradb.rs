use super::{Axis::*, Property, Tier::*};

/// The crates this family's models cover.
pub(super) const CRATES: &str = "p2p";

pub(super) const PROPERTIES: &[Property] = &[
    Property {
        family: "Inbound stream admission",
        name: "INV_ResidentWithinBudget / INV_ShareBound / LIVE_HealthyHandled / LIVE_WaitEnds",
        axis: Tla,
        anchor: "crates/database/pinc/src/serve.rs Node::serve_stream, Node::admit; crates/database/pinc/src/inbound_budget.rs InboundBudget::admit, InboundBudget::peer_share, InboundDeadlines::body; crates/database/p2p/src/sync/dispatch_queue.rs dispatch_queue; crates/database/p2p/src/sync/event_dispatcher.rs run_event_dispatcher",
        model_ref: "MC_InboundAdmission_{Green,Red_IdleOnly,Red_NoDeadline,Red_NoReadDeadline,Red_NoShare,Red_PerConnection,Red_ReadFirst,Red_ReleaseOnQueue,Red_SharedBudget,Red_SharedDrain}.cfg",
        tiers: &[Boundary],
        bound_by: "",
    },
    Property {
        // A request shed while every rejection worker is busy is dropped. Its
        // stream closes empty, so the requester sees Refused (CAR) or
        // Transport (PushLog) instead of Busy, and spends free refusals, stall
        // budget and an attempt. Retries stay bounded by DagFetchBudget and the
        // per-root clock.
        family: "Inbound stream admission",
        name: "A request shed past the rejection workers is answered by a closed stream, not Busy",
        axis: Tla,
        anchor: "crates/database/p2p/src/sync/event_dispatcher.rs run_event_dispatcher, MAX_ACTIVE_REJECTIONS",
        model_ref: "MC_InboundAdmission_Green.cfg",
        tiers: &[Boundary],
        bound_by: "",
    },
    Property {
        family: "Inbound stream admission",
        name: "INV_OnlyRegisteredServed / INV_ShareBound / INV_RoomIsTheRequest / INV_RevokedIsCut / INV_ShutdownLeavesNone / INV_DeadlineResets / INV_CancelFailsFinish / INV_BridgeBounded / INV_RequestNeedsHandler / INV_NoHiddenCut / INV_EdgeCutAtShutdown / LIVE_HandlerEnds / LIVE_CancelledHandlerStops / LIVE_HandlerStops",
        axis: Tla,
        anchor: "crates/database/pinc/src/serve.rs Node::serve_stream, Node::admit, serve_protocol, HandlerHold, HandlerTask; crates/database/pinc/src/stream_protocols.rs StreamProtocols::get, ProtocolRequest::release, StreamHandler::handle; crates/database/pinc/src/protocol_stream.rs bridge, StreamCancel, StreamCancel::fire, pump_send, pump_recv, finish_outcome, ProtocolRecvStream::handled; crates/foundation/edge/src/handle.rs Edge::spawn; crates/foundation/edge/src/task.rs Task::within; crates/building-blocks/telemetry/src/metrics.rs record_embedder_handler_hold; crates/database/pinc/src/endpoint.rs Node::deny; crates/database/pinc/src/command.rs Command::Shutdown",
        model_ref: "MC_EmbedderStream_{Green,Red_AnyTag,Red_UntilReturn,Red_NoDeadline,Red_BarOnly,Red_NoAbort,Red_NoDropSignal,Red_AnyCancel,Red_Unbounded,Red_NoCancelDelivery,Red_ResetAfterYield,Red_RefusedSpawnHolds,Red_EdgeDeadline,Red_EdgeExpiresBeforeStop,Red_Detach}.cfg",
        tiers: &[Boundary],
        bound_by: "",
    },
    Property {
        family: "Inbound stream admission",
        name: "INV_BusyDeliversNothing",
        axis: Tla,
        anchor: "crates/database/pinc/src/stream_open.rs open_protocol_stream; crates/database/pinc/src/protocol_stream.rs bridge, pump_send",
        model_ref: "MC_EmbedderStreamOpen_{Green,Red_WriteFirst}.cfg",
        tiers: &[Boundary],
        bound_by: "",
    },
    Property {
        family: "Inbound stream admission",
        name: "INV_FinishTruthful / INV_ReasonKept / INV_CountBounded / INV_BytesBounded",
        axis: Tla,
        anchor: "crates/database/pinc/src/protocol_stream.rs ProtocolSendStream::run, ProtocolSendStream::finish_ops, ProtocolSendStream::flush, ProtocolSendStream::answer, pump_send, bridge, HANDLER_SEND_AHEAD",
        model_ref: "MC_BridgeSendAhead_{Green,Green_Opener,Red_NoFlush,Red_SendFailClosed,Red_UnboundedCount,Red_UnboundedBytes}.cfg",
        tiers: &[Boundary],
        bound_by: "",
    },
    Property {
        family: "Inbound stream admission",
        name: "run_keeps_ahead / answer_keeps_ahead / run_count_bounded / run_bytes_bounded / answer_count_bounded / answer_bytes_bounded",
        axis: Lean,
        anchor: "crates/database/pinc/src/protocol_stream.rs ProtocolSendStream::run, ProtocolSendStream::answer, SEND_QUEUE, HANDLER_SEND_AHEAD",
        model_ref: "BridgeSendAhead (lake build)",
        tiers: &[Boundary],
        bound_by: "",
    },
    Property {
        family: "Inbound stream admission",
        name: "register_all_valid / register_serves_each_as_given / reserved_tags_find_nothing / unregistered_tags_find_nothing / a_repeated_tag_is_refused",
        axis: Lean,
        anchor: "crates/database/pinc/src/stream_protocols.rs StreamProtocol::validate, StreamProtocols::new, StreamProtocols::get",
        model_ref: "StreamProtocols (lake build)",
        tiers: &[Boundary],
        bound_by: "",
    },
    Property {
        family: "Inbound stream admission",
        name: "acquire_conserves / release_all_restores / admit_failure_keeps_nothing",
        axis: Lean,
        anchor: "crates/database/pinc/src/inbound_budget.rs InboundBudget::admit, InboundLease",
        model_ref: "ByteBudget (lake build)",
        tiers: &[Boundary],
        bound_by: "",
    },
];
