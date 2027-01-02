use super::{Axis::*, Property, Tier::*};

/// The crates this family's models cover.
pub(super) const CRATES: &str = "p2p, defra-node";

pub(super) const PROPERTIES: &[Property] = &[
    Property {
        family: "Inbound stream admission",
        name: "INV_ResidentWithinBudget / INV_ShareBound / LIVE_HealthyHandled / LIVE_WaitEnds",
        axis: Tla,
        anchor: "crates/database/pinc/src/serve.rs Node::serve_stream, Node::admit; crates/database/pinc/src/inbound_budget.rs InboundBudget::admit, InboundBudget::peer_share, InboundDeadlines::body; crates/database/p2p/src/sync/dispatch_queue.rs dispatch_queue; crates/database/p2p/src/sync/event_dispatcher.rs run_event_dispatcher, run_event_dispatcher_erased",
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
        anchor: "crates/database/p2p/src/sync/event_dispatcher.rs run_event_dispatcher, run_event_dispatcher_erased, MAX_ACTIVE_REJECTIONS",
        model_ref: "MC_InboundAdmission_Green.cfg",
        tiers: &[Boundary],
        bound_by: "",
    },
    Property {
        // A CAR serve that finds its lane full waits a bounded time for a
        // slot; the freed slot goes to the peer running the fewest serves.
        // Past the wait, or with the room full, it is answered busy, and a
        // finishing serve answers the requests past their wait before it
        // hands its slot on (#2536).
        family: "Inbound stream admission",
        name: "INV_Capacity / INV_SlotsAccounted / INV_WorkConserving / INV_RoomBounded / INV_BusyOnlyWhenFull / INV_FairGrant / INV_NoLateGrant / LIVE_Answered: a full CAR-serve lane waits, grants fairly, never to a request past its wait, and ends every request served, busy or closed",
        axis: Tla,
        anchor: "crates/database/p2p/src/sync/car_serve_admission.rs ServeAdmission::offer, ServeAdmission::release, ServeAdmission::pop_expired; crates/database/p2p/src/sync/event_dispatcher.rs run_event_dispatcher, run_event_dispatcher_erased, spawn_serve, spawn_dispatched, refuse, ServeSlot",
        model_ref: "MC_CarServeAdmission_{Green,Red_NoCapacity,Red_ShedAtOnce,Red_UnboundedRoom,Red_NoGrant,Red_FifoGrant,Red_LeakOnFail,Red_GrantLate,Red_LeaveLate,Red_PushRead,Red_CarRead}.cfg",
        tiers: &[Boundary],
        bound_by: "crates/database/p2p/src/sync/event_dispatcher_serve_tests.rs a_serve_that_finds_the_lane_full_waits_for_a_slot, a_wait_that_runs_out_is_answered_busy, a_release_answers_a_waiter_that_ran_out_before_the_timer, a_freed_slot_goes_to_the_peer_holding_the_fewest_serves, a_peer_past_its_share_of_the_waiting_room_is_answered_busy_at_once; crates/database/p2p/src/sync/car_serve_admission_tests.rs a_released_slot_never_goes_to_a_request_past_its_deadline, a_release_leaves_no_request_waiting_beside_the_freed_slot, every_expired_waiter_leaves_before_the_grant",
    },
    Property {
        // Protected documents are withheld from replicators that cannot read
        // them on both live head pushes and rooted CAR serving.
        family: "Inbound stream admission",
        name: "INV_NoProtectedPushToNonReader / INV_NoProtectedCarToNonReader: a protected head or rooted CAR descendant never reaches a non-reading replicator",
        axis: Tla,
        anchor: "crates/database/p2p/src/sync/coordinator/broadcast.rs push_jobs, replicator_may_read; crates/database/p2p/src/sync/coordinator/event_handler/car.rs filter_car_response_blocks; crates/database/p2p/src/sync/coordinator/selective_car_access.rs HeadHintCarAuthority::peer_may_read_block; crates/database/db/src/merge/push_docs.rs peer_may_read_blocks",
        model_ref: "MC_CarServeAdmission_{Green,Red_PushRead,Red_CarRead}.cfg",
        tiers: &[Boundary],
        bound_by: "crates/database/p2p/src/sync/coordinator/access_tests.rs protected_car_descendants_require_read_access_for_replicators_and_rooted_grants; crates/database/p2p/src/sync/coordinator/broadcast_tests.rs protected_head_is_withheld_from_a_non_reader_and_counted; crates/database/db/tests/merge/push_docs_replay.rs a_protected_head_is_withheld_from_a_non_reader_and_sent_after_admission",
    },
    Property {
        family: "Inbound stream admission",
        name: "empty_healthy / offer_healthy / offer_waits_only_when_full / offer_admits_when_free / offer_sheds_only_when_room_full / release_healthy / release_grants_a_waiter / expire_healthy / expireLate_healthy / releaseAt_healthy / releaseAt_grants_a_live_waiter / releaseAt_grants_no_late_waiter",
        axis: Lean,
        anchor: "crates/database/p2p/src/sync/car_serve_admission.rs ServeAdmission::offer, ServeAdmission::release, ServeAdmission::pop_expired",
        model_ref: "CarServeAdmission (lake build)",
        tiers: &[Boundary],
        bound_by: "crates/database/p2p/src/sync/car_serve_admission_tests.rs a_full_lane_holds_the_request_until_a_slot_frees, the_room_is_bounded_overall_and_per_peer, an_expired_wait_is_returned_to_be_answered_busy, a_released_slot_never_goes_to_a_request_past_its_deadline, a_release_leaves_no_request_waiting_beside_the_freed_slot, every_expired_waiter_leaves_before_the_grant",
    },
    Property {
        family: "Inbound stream admission",
        name: "deliver_refuses_non_reader / deliver_admits_reader / deliver_admits_unprotected",
        axis: Lean,
        anchor: "crates/database/p2p/src/sync/coordinator/selective_car_access.rs HeadHintCarAuthority::peer_may_read_block; crates/database/p2p/src/sync/coordinator/broadcast.rs replicator_may_read",
        model_ref: "CarServeAdmission (lake build)",
        tiers: &[Boundary],
        bound_by: "crates/database/p2p/src/sync/coordinator/broadcast_tests.rs protected_head_is_withheld_from_a_non_reader_and_counted",
    },
    Property {
        family: "Inbound stream admission",
        name: "INV_OnlyRegisteredServed / INV_ShareBound / INV_RoomIsTheRequest / INV_RevokedIsCut / INV_ShutdownLeavesNone / INV_DeadlineResets / INV_CancelFailsFinish / INV_BridgeBounded / INV_RequestNeedsHandler / INV_EdgeCutAtStop / LIVE_HandlerEnds / LIVE_CancelledHandlerStops / LIVE_HandlerStops",
        axis: Tla,
        anchor: "crates/database/pinc/src/serve.rs Node::serve_stream, Node::admit, serve_protocol, HandlerHold, HandlerTask; crates/database/pinc/src/stream_protocols.rs StreamProtocols::get, ProtocolRequest::release, StreamHandler::handle; crates/database/pinc/src/protocol_stream.rs bridge, StreamCancel, StreamCancel::fire, pump_send, pump_recv, finish_outcome, ProtocolRecvStream::handled; crates/foundation/edge/src/handle.rs Edge::spawn; crates/foundation/edge/src/task.rs Task::within; crates/building-blocks/telemetry/src/metrics.rs record_embedder_handler_hold; crates/database/pinc/src/endpoint.rs Node::deny; crates/database/pinc/src/command.rs Command::Shutdown",
        model_ref: "MC_EmbedderStream_{Green,Red_AnyTag,Red_UntilReturn,Red_NoDeadline,Red_BarOnly,Red_NoAbort,Red_NoDropSignal,Red_AnyCancel,Red_Unbounded,Red_NoCancelDelivery,Red_ResetAfterYield,Red_RefusedSpawnHolds,Red_EdgeDeadline,Red_EdgeExpiresBeforeStop,Red_ResetBeforeStop,Red_Detach}.cfg",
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
        name: "QueueAlive / ExactReply: a reset keeps the queue open and cancellation cannot acknowledge a stop",
        axis: Tla,
        anchor: "crates/database/pinc/src/protocol_stream.rs ProtocolSendStream::reset, pump_recv",
        model_ref: "MC_StreamCodeRace_{Green,Red_Close,Red_Cancel}.cfg",
        tiers: &[Boundary],
        bound_by: "crates/database/pinc/src/protocol_stream.rs reset_keeps_the_queue_open_until_confirmed, cancellation_does_not_confirm_a_stop",
    },
    Property {
        family: "Inbound stream admission",
        name: "INV_NoReservedOnWire / INV_AcceptedCodeExact / INV_OpenerSeesExactCode / INV_RefusalStaysLocal / ResetGoesOut: a handler's application reset or stop carries codes from 16 to 2^63 - 1 unchanged, even past a write in flight, while reserved and unencodable codes are refused locally",
        axis: Tla,
        anchor: "crates/database/pinc/src/protocol_stream.rs validate_app_code, APP_CODE_MIN, APP_CODE_MAX, ProtocolSendStream::reset, ProtocolRecvStream::stop, pump_send, pump_recv; crates/database/pinc/src/stream_protocols.rs StreamProtocol, StreamHandler",
        model_ref: "MC_StreamApplicationCode_{Green,Green_Reserved,Green_Stop,Green_MidWrite,Green_TooLarge,Red_Unchecked,Red_UncheckedZero,Red_NoMax,Red_WaitsOnWrite}.cfg",
        tiers: &[Boundary],
        bound_by: "crates/database/pinc/src/tests/protocol_streams.rs a_handler_resets_a_stream_with_its_application_code, a_handler_stops_an_upload_with_its_application_code, reserved_and_unencodable_codes_are_refused_and_leave_the_stream_usable, a_reset_abandons_a_write_blocked_on_the_stream_window; crates/database/pinc/src/protocol_stream.rs application_codes_cannot_use_the_nodes_range",
    },
    Property {
        family: "Inbound stream admission",
        name: "INV_ActiveWithinLimit / INV_Accounting / INV_ExcessNotServed: a peer never runs more than max_streams_per_peer handlers of one protocol, excess streams are refused busy, and only admitted streams run handlers",
        axis: Tla,
        anchor: "crates/database/pinc/src/stream_protocols.rs StreamProtocol::validate, StreamProtocol::max_streams_per_peer, Registered::acquire_stream, ProtocolStreams::acquire, ProtocolStreamLease; crates/database/pinc/src/serve.rs Node::serve_stream, serve_protocol",
        model_ref: "MC_StreamLimit_{Green,Red_NoLimit}.cfg",
        tiers: &[Boundary],
        bound_by: "crates/database/pinc/src/tests/protocol_streams.rs a_protocol_limit_resets_excess_streams_busy_before_the_handler; crates/database/pinc/src/stream_protocols.rs a_zero_stream_limit_is_refused; tools/integration-test/tests/testo/net/stream_protocols.rs a_peer_cannot_open_more_streams_than_the_protocol_allows",
    },
    Property {
        family: "Inbound stream admission",
        name: "INV_ServedNeedsInstalledHandler / INV_RefusedNotAcknowledged / INV_ContextNeedsLiveNode / INV_HeldNeedsLiveNode / INV_DropFreesHandler: a stream handled before install resets, the context and held handles refuse once shutdown or drop begins, and dropping the node frees a weak handler",
        axis: Tla,
        anchor: "crates/entry-points/defra-node/src/stream_protocols.rs NodeHandle, NodeHandle::is_shutdown, NodeHandle::execute_request, StopOnDrop, StreamContext, StreamContext::node, StreamContext::local_peer_id, PendingStreamHandler::handle, BuilderStreamProtocol, DeferredStreamProtocol, BuiltStreamProtocol; crates/entry-points/defra-node/src/node_builder.rs NodeBuilder::with_stream_protocol_with, NodeBuilder::build; crates/entry-points/defra-node/src/lib.rs NodeState._stream_node_stop, Node::shutdown; crates/entry-points/defra-node/src/assemble.rs NodeState.stream_node; crates/entry-points/defra-node/src/managed_p2p.rs ManagedP2PSystem::close_scope, ShutdownHandle::drop; crates/database/pinc/src/stream_protocols.rs InboundStream::local",
        model_ref: "MC_StreamHandlerContext_{Green,Red_Acknowledge,Red_Cycle,Red_DropNoStop,Red_LastPeer,Red_LateStop,Red_NoExecuteCheck,Red_NoFilter,Red_PendingServed}.cfg",
        tiers: &[Boundary],
        bound_by: "crates/entry-points/defra-node/tests/unit/pending_stream.rs a_pending_handler_resets_before_install_and_serves_afterwards; crates/entry-points/defra-node/tests/integration/stream_protocols.rs stream_context_names_the_node_and_its_handler_is_freed_with_the_node, a_node_given_an_edge_frees_its_handler_when_dropped, the_context_refuses_once_the_node_shuts_down, a_held_handle_refuses_once_the_node_is_dropped; tools/integration-test/tests/testo/net/stream_protocols.rs a_handler_gets_its_node_and_local_peer_id",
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
        name: "register_all_valid / register_serves_each_as_given / reserved_tags_find_nothing / unregistered_tags_find_nothing / a_repeated_tag_is_refused / a_tag_named_by_two_is_refused / the_pieces_tag_is_valid / a_zero_stream_limit_is_refused / drop_closes_scope / stopped_refuses_both",
        axis: Lean,
        anchor: "crates/database/pinc/src/stream_protocols.rs StreamProtocol::validate, StreamProtocols::new, StreamProtocols::get; crates/entry-points/defra-node/src/lib.rs NodeState._stream_node_stop; crates/entry-points/defra-node/src/stream_protocols.rs StopOnDrop, StreamContext::node, NodeHandle::execute_request; crates/entry-points/defra-node/src/managed_p2p.rs ManagedP2PSystem::close_scope, ShutdownHandle::drop",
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
