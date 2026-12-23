use super::{Axis::*, Property, Tier::*};

/// The crates this family's models cover.
pub(super) const CRATES: &str = "events, db, http, query, ffi";

pub(super) const PROPERTIES: &[Property] = &[
    Property {
        family: "SSE loss and error delivery",
        name: "INV_DetectedLossEnds / LossEndsStream / INV_LossReported: a dropped update wakes the FFI service, which reports a resync instead of processing the next message or silently ending",
        axis: Tla,
        anchor: "crates/foundation/events/src/channel_bus.rs ChannelBus::publish_raw; crates/entry-points/ffi/src/query/exec.rs subscribe, start_subscription; crates/entry-points/ffi/src/subscription/mod.rs defra_subscription_poll",
        model_ref: "MC_SseDelivery_{Green,Red_Overflow,Red_Wakeup}.cfg; MC_DeliveryFrames_{Green,Red_Eof}.cfg",
        tiers: &[Boundary],
        bound_by: "crates/entry-points/ffi/src/query/exec/tests.rs polling_a_gap_reports_resync_before_the_subscription_ends, polling_a_clean_end_reports_no_gap",
    },
    Property {
        family: "SSE loss and error delivery",
        name: "loss_aware_closes / loss_requires_recovery / live_reports_a_loss: the FFI GraphQL subscriber reports a lost update even at the end of the queue",
        axis: Lean,
        anchor: "crates/entry-points/ffi/src/query/exec.rs subscribe, start_subscription; crates/entry-points/ffi/src/subscription/mod.rs defra_subscription_poll",
        model_ref: "SseDelivery (lake build); DeliveryFrameOrder (lake build)",
        tiers: &[Boundary],
        bound_by: "crates/entry-points/ffi/src/query/exec/tests.rs polling_a_gap_reports_resync_before_the_subscription_ends, polling_a_clean_end_reports_no_gap",
    },
    Property {
        family: "SSE loss and error delivery",
        name: "INV_DetectedLossEnds / INV_ErrorForwarded / LossEndsStream",
        axis: Tla,
        anchor: "crates/foundation/events/src/channel_bus.rs ChannelBus::publish_raw; crates/database/db/src/stream/delivery/graphql.rs graphql; crates/surfaces/http/src/handlers/graphql/query.rs graphql_sse; crates/surfaces/http/tests/integration/graphql_sse_recovery.rs",
        model_ref: "MC_SseDelivery_{Green,Red_*}.cfg",
        tiers: &[Boundary],
        bound_by: "crates/surfaces/http/tests/integration/graphql_sse_recovery.rs overflow_ends_the_graphql_stream_before_a_queued_result, query_error_is_delivered_even_without_rows",
    },
    Property {
        family: "SSE loss and error delivery",
        name: "loss_requires_recovery / loss_aware_closes / raw_stays_open / errors_are_forwarded / empty_is_skipped / denial_has_code / other_has_no_denial",
        axis: Lean,
        anchor: "crates/foundation/events/src/channel_bus.rs ChannelBus::publish_raw; crates/database/db/src/stream/delivery/graphql.rs graphql; crates/surfaces/http/src/handlers/graphql/query.rs graphql_sse; crates/engine/query/src/executor.rs QueryResponseError::from_query_error",
        model_ref: "SseDelivery (lake build)",
        tiers: &[Boundary],
        bound_by: "crates/foundation/events/tests/unit/channel_bus.rs overflow_wakes_reader_that_drained_before_loss_was_recorded, ordinary_raw_subscription_remains_open_after_overflow; crates/surfaces/http/tests/integration/graphql_sse_recovery.rs typed_permission_refusal_keeps_its_code_in_the_graphql_stream",
    },
    Property {
        // A subscription is subscribed first and checked once through the
        // plain path after, raced with closing: a bad filter is the stream's
        // only result, a check that failed for a reason that passes keeps
        // the stream (and the update that finds it bad reports it), and no
        // update committed after the registration is lost.
        family: "SSE loss and error delivery",
        name: "INV_BadNeverStreams / INV_BadIsReported / INV_GoodNeverRefused / INV_NoLostUpdate / LIVE_ClosingEnds / LIVE_BadUpdateReported: a bad filter never streams and is reported, a good one is never refused even when its check met a failure that passes, an update committed while the subscription is registered reaches a valid subscription, closing ends every stream, a bad request kept past a failure that passes is reported by the update that finds it",
        axis: Tla,
        anchor: "crates/database/db/src/stream/delivery/graphql.rs graphql; crates/surfaces/http/src/handlers/graphql/query.rs graphql_sse; crates/entry-points/ffi/src/query/exec.rs subscribe; crates/engine/query/src/subscription.rs open_failure, update_refused; crates/engine/query/src/error.rs QueryError::is_invalid_request; tools/integration-test/src/actions/query/subscription.rs SubscriptionRequest::open",
        model_ref: "MC_SubscriptionOpenCheck_{Green,Red_SkipCheck,Red_CheckThenSubscribe,Red_CheckIgnoresClosing,Red_TransientRefuses,Red_UpdateDropsInvalid}.cfg",
        tiers: &[Boundary],
        bound_by: "crates/surfaces/http/tests/integration/graphql_sse_recovery.rs a_subscription_the_plain_path_refuses_sends_its_error_then_completes, a_transient_failure_at_open_keeps_the_stream; crates/engine/query/tests/integration/filter_shape_checks.rs a_failed_lookup_does_not_make_the_request_invalid, a_bad_cursor_argument_makes_the_request_invalid; crates/engine/query/src/subscription.rs only_an_invalid_request_refuses_an_update; crates/surfaces/http/tests/integration/sse_ends_when_closing.rs a_graphql_subscription_ends_when_its_edge_closes; tools/integration-test/tests/testo/subscription/with_filter_unknown.rs subscription_with_an_unknown_filter_field_is_refused_on_open, subscription_with_a_valid_filter_variable_streams",
    },
    Property {
        family: "SSE loss and error delivery",
        name: "bad_open_reports_then_completes / transient_open_keeps_stream / closing_open_completes / only_invalid_open_is_refused / ffi_invalid_update_reports_then_ends / ffi_only_invalid_update_ends: an invalid open sends its error and completes, a check that failed for a reason that passes keeps the stream, closing completes it, only an invalid open is refused, and an FFI update that finds the request invalid sends it and ends the subscription, which nothing else ends",
        axis: Lean,
        anchor: "crates/database/db/src/stream/delivery/graphql.rs graphql; crates/surfaces/http/src/handlers/graphql/query.rs graphql_sse; crates/engine/query/src/subscription.rs open_failure, update_refused; crates/entry-points/ffi/src/query/exec.rs subscribe",
        model_ref: "SseDelivery (lake build)",
        tiers: &[Boundary],
        bound_by: "crates/surfaces/http/tests/integration/graphql_sse_recovery.rs a_subscription_the_plain_path_refuses_sends_its_error_then_completes, a_transient_failure_at_open_keeps_the_stream; crates/engine/query/src/subscription.rs only_an_invalid_request_refuses_an_update",
    },
    Property {
        // A write's event carries its request's origin tag from the moment
        // it registers, so a subscription with the same tag skips it before
        // any query, whether the write's response reaches the client first
        // or last, and a client sharing the writer's identity still gets it.
        family: "SSE loss and error delivery",
        name: "INV_NoQueryForOwn / INV_OthersDelivered: a subscription never runs a query for an update its own origin made, however the write's response races the event, and another client acting as the same identity still receives it",
        axis: Tla,
        anchor: "crates/database/db/src/event/emission.rs register_update_event_callback; crates/surfaces/http/src/auth_middleware.rs origin_from_headers; crates/database/db/src/stream/delivery/graphql.rs graphql; crates/surfaces/http/src/handlers/graphql/query.rs graphql_sse; crates/engine/query/src/subscription.rs subscription_accepts_origin",
        model_ref: "MC_SubscriptionOrigin_{Green,Red_ByIdentity,Red_ByDocId,Red_Untagged}.cfg",
        tiers: &[Boundary],
        bound_by: "tools/integration-test/tests/testo/subscription/with_origin.rs a_subscription_skips_the_updates_its_own_origin_made",
    },
    Property {
        // A subscription whose root field is a plain collection selection
        // resolves that collection's stable ID when the stream opens and
        // skips, before any query, an update another collection published.
        // The comparison reads `observation_collection_id`, so a chunk
        // rebuild or a merge of the subscribed collection still delivers.
        family: "SSE loss and error delivery",
        name: "INV_NoQueryForOther / INV_SameSkipped: a subscription runs no query for another collection's update, and never skips one of its own, a chunk rebuild or a merge included",
        axis: Tla,
        anchor: "crates/engine/query/src/subscription.rs subscription_accepts_collection, subscription_collection_name, subscription_collection_filter; crates/database/db/src/stream/delivery/graphql.rs graphql; crates/surfaces/http/src/handlers/graphql/query.rs graphql_sse; crates/database/db/src/stream/delivery/collections.rs subscription_collection_id; crates/entry-points/ffi/src/query/exec.rs subscribe; crates/foundation/events/src/event.rs Update::observation_collection_id",
        model_ref: "MC_SubscriptionCollection_{Green,Red_ByVersionId,Red_SkipAll,Red_NoFilter}.cfg",
        tiers: &[Boundary],
        bound_by: "tools/integration-test/tests/testo/subscription/with_collection.rs another_collections_update_is_skipped_before_its_query, a_merged_update_of_the_subscribed_collection_is_delivered, a_live_views_subscription_skips_no_source_update; crates/database/db/tests/stream/delivery.rs another_collections_update_runs_no_query_and_a_merge_of_its_own_does; crates/surfaces/http/tests/integration/subscription_collection_skip.rs another_collections_update_runs_no_query, a_chunk_rebuild_or_merge_of_the_subscribed_collection_still_runs_its_query",
    },
    Property {
        family: "SSE loss and error delivery",
        name: "collection_skip_only_other / no_name_skips_nothing / same_collection_queried / version_id_would_be_skipped: the collection filter skips exactly another collection's update, never one of the subscribed collection's, and an unknown collection skips nothing",
        axis: Lean,
        anchor: "crates/engine/query/src/subscription.rs subscription_accepts_collection",
        model_ref: "SseDelivery (lake build)",
        tiers: &[Boundary],
        bound_by: "crates/engine/query/src/subscription.rs the_collection_filter_skips_only_another_collection, a_plain_root_select_names_its_collection_and_no_other_shape_does",
    },
    Property {
        family: "SSE loss and error delivery",
        name: "origin_skips_only_own / untagged_subscription_skips_nothing / untagged_update_reaches_all / own_update_skipped / origin_never_hides_loss / others_unchanged: a subscription skips exactly the updates carrying its own tag, whatever their query would answer, never hides a loss, and answers every other update as without a tag",
        axis: Lean,
        anchor: "crates/engine/query/src/subscription.rs subscription_accepts_origin; crates/database/db/src/stream/delivery/graphql.rs graphql; crates/surfaces/http/src/handlers/graphql/query.rs graphql_sse",
        model_ref: "SseDelivery (lake build)",
        tiers: &[Boundary],
        bound_by: "tools/integration-test/tests/testo/subscription/with_origin.rs a_subscription_skips_the_updates_its_own_origin_made",
    },
];
