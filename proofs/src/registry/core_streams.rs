use super::{Axis::*, Property, Tier::*};

/// The crates this family's models cover.
pub(super) const CRATES: &str = "db, http";

pub(super) const PROPERTIES: &[Property] = &[
    Property {
        family: "Core streams",
        name: "INV_StartFirst / INV_OneOpenWave / INV_SignedOnlySent / INV_NothingAfterSecondStart / INV_NothingAfterResponse: a client-sign session works only after its start, has at most one wave waiting, counts only answers for waves it sent, ends when a second start arrives, and sends nothing after its response",
        axis: Tla,
        anchor: "crates/database/db/src/stream/signing/serve.rs serve; crates/database/db/src/stream/signing/waves.rs SigningWaves::answer; crates/surfaces/http/src/client_signing.rs run",
        model_ref: "MC_SigningSessionFrames_{Green,Red_Start,Red_Overlap,Red_Stray,Red_After,Red_Restart}.cfg",
        tiers: &[Boundary],
        bound_by: "crates/database/db/tests/stream/signing_session.rs a_session_sends_each_wave_after_the_last_answer_then_its_response, a_keep_alive_before_a_waves_answer_does_not_end_the_session, a_keep_alive_before_the_start_does_not_end_the_session, an_answer_for_a_wave_never_sent_refuses_the_session, a_session_that_does_not_open_with_its_start_sends_nothing, a_wave_too_large_for_the_transport_ends_the_session_with_its_notice, a_second_start_between_waves_ends_the_session, a_result_after_the_last_wave_still_reaches_the_client, a_clean_response_reports_the_socket_reusable",
    },
    Property {
        family: "Core streams",
        name: "INV_ReadyBeforeData / INV_TerminalLast / INV_NothingAfterComplete / INV_EndsWithComplete / INV_LossReported / ClosingEnds: a subscription is ready before its data, sends only complete after an error or resync notice, ends with exactly one complete, reports a loss recorded before its queue ended instead of reading it as a plain end (the raw event stream, which cannot see a drop, keeps only the frame order and closing claims), and ends once the server closes, also while its scoped query or visibility check is pending",
        axis: Tla,
        anchor: "crates/database/db/src/stream/delivery/graphql.rs graphql; crates/database/db/src/stream/delivery/event_bus.rs events; crates/database/db/src/stream/closing.rs unless_closing; crates/surfaces/http/src/handlers/delivery.rs sse",
        model_ref: "MC_DeliveryFrames_{Green,Green_Raw,Red_Ready,Red_Error,Red_After,Red_Complete,Red_Close,Red_Pending,Red_Eof}.cfg",
        tiers: &[Boundary],
        bound_by: "crates/database/db/tests/stream/delivery.rs a_subscription_is_ready_before_its_data_and_completes_last, a_subscription_refused_at_open_sends_its_error_then_completes_without_ready, a_failed_result_is_the_last_before_complete, a_lost_update_requires_a_resync_then_completes, a_loss_recorded_before_the_queue_ended_is_a_resync_not_a_plain_end, a_queue_that_ends_without_a_loss_completes_without_a_resync, closing_during_the_open_check_completes_at_once, closing_while_a_scoped_query_is_pending_completes_at_once, closing_while_a_visibility_check_is_pending_completes_at_once, the_event_bus_delivers_only_what_the_subscriber_may_observe",
    },
    Property {
        family: "Core streams",
        name: "deliver_ordered / deliver_ends_complete / deliver_one_complete / live_reports_a_loss / closing_ends_live",
        axis: Lean,
        anchor: "crates/database/db/src/stream/delivery/graphql.rs graphql; crates/database/db/src/stream/delivery/event_bus.rs events",
        model_ref: "DeliveryFrameOrder (lake build)",
        tiers: &[Boundary],
        bound_by: "crates/database/db/tests/stream/delivery.rs a_subscription_is_ready_before_its_data_and_completes_last, a_failed_result_is_the_last_before_complete, a_lost_update_requires_a_resync_then_completes, a_loss_recorded_before_the_queue_ended_is_a_resync_not_a_plain_end, closing_while_a_scoped_query_is_pending_completes_at_once, closing_while_a_visibility_check_is_pending_completes_at_once",
    },
];
