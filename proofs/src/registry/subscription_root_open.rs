use super::{Axis::*, Property, Tier::*};

pub(super) const CRATES: &str = "query, db, http, events";

pub(super) const PROPERTIES: &[Property] = &[
    Property {
        family: "Subscription root open",
        name: "BoundedWork / CountEveryPath / CachedDepth / CloneSingleton",
        axis: Tla,
        anchor: "crates/engine/query/src/subscription/root_fields.rs collect_root_fields, single_root_field; crates/engine/query/src/subscription.rs scope_root_selection",
        model_ref: "MC_SubscriptionRootMemo_*.cfg",
        tiers: &[Boundary],
        bound_by: "crates/engine/query/src/subscription/root_fields_tests.rs repeated_dag_work_is_linear_and_every_repeat_counts, a_single_root_is_borrowed_from_the_document, shallow_first_cache_checks_the_longest_suffix_on_a_deeper_path, wide_roots_count_every_spread_without_owning_payloads, a_root_count_past_the_word_size_saturates_instead_of_wrapping; tools/integration-test/tests/testo/subscription/root_transport.rs repeated_root_fragments_keep_plain_json_transport",
    },
    Property {
        family: "Subscription root open",
        name: "deeper_path_refused / child_is_covered / reuse_counts_each_path / memo_hit / expansions_bounded / rejected_roots_not_cloned / direct_zero / named_zero",
        axis: Lean,
        anchor: "crates/engine/query/src/subscription/root_fields.rs collect_root_fields, single_root_field; crates/engine/query/src/subscription.rs scope_root_selection",
        model_ref: "SubscriptionRootMemo (lake build)",
        tiers: &[Boundary],
        bound_by: "crates/engine/query/src/subscription/root_fields_tests.rs repeated_dag_work_is_linear_and_every_repeat_counts, a_single_root_is_borrowed_from_the_document, shallow_first_cache_checks_the_longest_suffix_on_a_deeper_path, first_walk_error_precedes_root_count_even_after_a_cache_hit, zero_budget_allows_inline_but_not_named_spreads_and_ignores_nested_depth; tools/integration-test/tests/testo/subscription/root_transport.rs repeated_root_fragments_keep_plain_json_transport",
    },
    Property {
        family: "Subscription root open",
        name: "CompleteRequired / EventOrder / EofRequired / ExactFrames / NoFalseFailure",
        axis: Tla,
        anchor: "tools/integration-test/src/actions/query/subscription.rs SubscriptionRequest::open_http; tools/integration-test/src/actions/query/subscription_error_sse.rs read_sse_error, parse_sse_error",
        model_ref: "MC_SubscriptionErrorResponse_*.cfg",
        tiers: &[Boundary],
        bound_by: "tools/integration-test/src/actions/query/subscription_error_sse.rs open_refusal_requires_next_then_complete; tools/integration-test/tests/testo/subscription/root_transport.rs inline_depth_and_missing_roots_keep_sse_error_responses, nested_fragment_budget_errors_stay_on_sse",
    },
    Property {
        family: "Subscription root open",
        name: "INV_ValidWalk / INV_NoFalsePlain",
        axis: Tla,
        anchor: "crates/engine/query/src/subscription/root_fields.rs collect_root_fields; crates/engine/query/src/subscription/operation_kind.rs selected_operation_is_subscription_with_limits",
        model_ref: "MC_SubscriptionRootNesting_{Green,Red_Cycle,Red_Depth,Red_Inline}.cfg",
        tiers: &[Behavioral],
        bound_by: "crates/engine/query/src/subscription/operation_kind_tests.rs routing_honors_fragment_cycles_and_the_nodes_nesting_limit, inline_wrappers_do_not_use_the_named_fragment_budget, nested_fragment_depth_is_checked_after_routing; tools/integration-test/tests/testo/subscription/root_transport.rs root_fragment_cycle_and_budget_errors_keep_plain_json_transport, inline_depth_and_missing_roots_keep_sse_error_responses, nested_fragment_budget_errors_stay_on_sse",
    },
    Property {
        family: "Subscription root open",
        name: "INV_SupportedOnly / INV_LegalCollection / INV_GraphqlError / INV_OtherCollectionSkipped / INV_RootCountJson / INV_RefusedBeforeSubscribe / INV_NoLeak / INV_NeverDeniedByShape",
        axis: Tla,
        anchor: "crates/engine/query/src/subscription.rs root_shape, root_shape_name, subscription_collection_name_with_limits; crates/engine/query/src/subscription/operation_kind.rs selected_operation_is_subscription_with_limits; crates/engine/query/src/query_parse/validation.rs validate_select_collection; crates/database/db/src/stream/delivery/graphql.rs refused_open, graphql; crates/engine/query/src/subscription.rs refuse_subscription_text; crates/foundation/events/src/subscription.rs Registration; crates/surfaces/http/src/handlers/graphql/query.rs graphql_transactional, graphql_sse",
        model_ref: "MC_SubscriptionRootOpen_{Green,Red_Unchecked,Red_Underscore,Red_Encrypted,Red_HttpError,Red_QueryGate,Red_MissingCollection,Red_SemanticRoute,Red_UnboundUnderscore,Red_RootCount,Red_SubscribeFirst,Red_LeakOnEnd,Red_AccessFirst}.cfg",
        tiers: &[Behavioral],
        bound_by: "tools/integration-test/tests/testo/subscription/unsupported_shapes.rs top_level_aggregate_subscription_is_refused_on_open, document_updates_subscription_is_refused_on_open, cursor_subscription_is_refused_on_open, encrypted_query_subscription_is_refused_on_open, underscore_collection_subscription_delivers_updates, unknown_underscore_subscription_is_refused_on_open, join_root_subscription_is_refused_on_open, underscore_collection_skips_another_collections_update, similarity_subscription_is_refused_on_open; tools/integration-test/tests/testo/subscription/root_transport.rs multiple_root_subscriptions_keep_plain_json_transport; crates/database/db/tests/stream/delivery_roots.rs unsupported_roots_are_refused_with_one_graphql_error_then_complete; crates/surfaces/http/tests/subscription_root_routing.rs semantic_root_errors_keep_the_selected_subscription_on_sse; tools/integration-test/tests/testo/subscription/unsupported_without_sse.rs an_embedded_only_view_interface_is_no_subscription_root; crates/surfaces/http/tests/subscription_open_release.rs an_open_the_query_refuses_leaves_no_subscriber_on_the_bus, a_stream_dropped_by_its_client_leaves_the_bus, an_unsupported_root_is_refused_before_access_is_decided, a_text_the_parser_refuses_is_answered_before_access_is_decided; crates/entry-points/defra-node/src/shutdown_bus_tests.rs shutdown_ends_a_subscription_the_embedder_still_holds; crates/foundation/events/tests/unit/channel_bus.rs a_dropped_subscription_leaves_the_bus_without_a_publish, a_receiver_taken_from_a_subscription_keeps_it_on_the_bus_until_dropped, dropping_the_bus_ends_its_subscriptions, subscriber_dropped_at_its_bound_reports_closed_and_leaves_the_bus",
    },
    Property {
        family: "Subscription root open",
        name: "SubscriptionRootOpen.underscore_is_collection / encrypted_refused / similarity_refused / accepted_has_scope / unknown_collection_refused / existing_underscore_opens / semantic_error_stays_streamed / invalid_root_count_stays_plain / selected_kind_exactly_one / ambiguous_operations_refused / cyclic_stays_plain / over_budget_stays_plain / inline_stays_streamed / unknown_underscore_message",
        axis: Lean,
        anchor: "crates/engine/query/src/subscription.rs root_shape, scope_root_field; crates/engine/query/src/subscription/root_fields.rs collect_root_fields; crates/engine/query/src/query_parse/validation.rs validate_select_collection; crates/engine/query/src/subscription/operation_kind.rs selected_operation_is_subscription_with_limits",
        model_ref: "SubscriptionRootOpen (lake build)",
        tiers: &[Boundary],
        bound_by: "tools/integration-test/tests/testo/subscription/unsupported_shapes.rs underscore_collection_subscription_delivers_updates, encrypted_query_subscription_is_refused_on_open, underscore_collection_filters_are_validated_on_open, similarity_subscription_is_refused_on_open; crates/engine/query/src/subscription.rs system_roots_without_subscription_scoping_are_refused_at_open_time; crates/engine/query/src/subscription/operation_kind_tests.rs routing_uses_the_selected_operation_not_the_first_keyword, semantic_errors_do_not_change_the_selected_operation_kind, multiple_expanded_roots_keep_plain_transport, routing_honors_fragment_cycles_and_the_nodes_nesting_limit, inline_wrappers_do_not_use_the_named_fragment_budget, nested_fragment_depth_is_checked_after_routing; tools/integration-test/tests/testo/subscription/root_transport.rs inline_depth_and_missing_roots_keep_sse_error_responses, nested_fragment_budget_errors_stay_on_sse",
    },
    Property {
        family: "Subscription root open",
        name: "INV_FieldError / INV_CountError / INV_ValidNeedsSse",
        axis: Tla,
        anchor: "crates/engine/query/src/query_parse/parser.rs parse_request_document, check_subscription_roots; crates/engine/query/src/subscription/root_fields.rs check_subscription_root",
        model_ref: "MC_SubscriptionPlainRefusal_{Green,Red_Transport,Red_Order}.cfg",
        tiers: &[Behavioral],
        bound_by: "tools/integration-test/tests/testo/subscription/unsupported_without_sse.rs aggregate_subscription_is_refused_without_sse, cursor_subscription_is_refused_without_sse, document_updates_subscription_is_refused_without_sse, join_subscription_is_refused_without_sse, similarity_subscription_is_refused_without_sse, encrypted_subscription_is_refused_without_sse, an_unsupported_field_among_several_roots_is_refused_without_sse, an_unsupported_root_is_refused_before_the_operation_is_selected, every_subscription_of_a_document_is_refused_before_one_is_selected, an_embedded_only_view_interface_is_no_subscription_root; tools/integration-test/tests/testo/subscription/root_transport.rs several_roots_with_an_unsupported_field_report_its_error_on_plain_json; crates/engine/query/src/subscription/root_fields_tests.rs an_unsupported_field_among_several_roots_is_refused_before_the_count, every_subscription_is_checked_before_one_is_selected, an_introspection_or_export_shortcut_does_not_skip_the_root_refusal; crates/engine/query/src/query_parse/validation.rs an_embedded_only_collection_is_no_subscription_root; crates/database/db/tests/stream/delivery_roots.rs unsupported_roots_are_refused_with_one_graphql_error_then_complete; crates/surfaces/http/tests/subscription_root_routing.rs semantic_root_errors_keep_the_selected_subscription_on_sse",
    },
];
