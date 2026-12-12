use super::{Axis::*, Property, Tier::*};

pub(super) const CRATES: &str = "query, db, http";

pub(super) const PROPERTIES: &[Property] = &[
    Property {
        family: "Subscription root open",
        name: "BoundedWork / CountOnce / CachedDepth / CloneSingleton",
        axis: Tla,
        anchor: "crates/engine/query/src/subscription/root_fields.rs collect_root_fields, single_root_field; crates/engine/query/src/subscription.rs scope_root_selection",
        model_ref: "MC_SubscriptionRootMemo_*.cfg",
        tiers: &[Boundary],
        bound_by: "crates/engine/query/src/subscription/root_fields_tests.rs repeated_dag_work_is_linear_and_single_root_is_borrowed, shallow_first_cache_checks_the_longest_suffix_on_a_deeper_path, wide_roots_count_ast_nodes_without_owning_payloads; tools/integration-test/tests/testo/subscription/root_transport.rs repeated_root_fragments_keep_sse_transport",
    },
    Property {
        family: "Subscription root open",
        name: "deeper_path_refused / child_is_covered / reuse_preserves_roots / expansions_bounded / rejected_roots_not_cloned / direct_zero / named_zero",
        axis: Lean,
        anchor: "crates/engine/query/src/subscription/root_fields.rs collect_root_fields, single_root_field; crates/engine/query/src/subscription.rs scope_root_selection",
        model_ref: "SubscriptionRootMemo (lake build)",
        tiers: &[Boundary],
        bound_by: "crates/engine/query/src/subscription/root_fields_tests.rs repeated_dag_work_is_linear_and_single_root_is_borrowed, shallow_first_cache_checks_the_longest_suffix_on_a_deeper_path, first_walk_error_precedes_root_count_even_after_a_cache_hit, zero_budget_allows_inline_but_not_named_spreads_and_ignores_nested_depth; tools/integration-test/tests/testo/subscription/root_transport.rs repeated_root_fragments_keep_sse_transport",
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
        name: "INV_SupportedOnly / INV_LegalCollection / INV_GraphqlError / INV_OtherCollectionSkipped / INV_RootCountJson",
        axis: Tla,
        anchor: "crates/engine/query/src/subscription.rs root_shape, root_shape_name, subscription_collection_name_with_limits; crates/engine/query/src/subscription/operation_kind.rs selected_operation_is_subscription_with_limits; crates/engine/query/src/query_parse/validation.rs validate_select_collection; crates/database/db/src/stream/delivery/graphql.rs graphql; crates/surfaces/http/src/handlers/graphql/query.rs graphql_transactional, graphql_sse",
        model_ref: "MC_SubscriptionRootOpen_{Green,Red_Unchecked,Red_Underscore,Red_Encrypted,Red_HttpError,Red_QueryGate,Red_MissingCollection,Red_SemanticRoute,Red_UnboundUnderscore,Red_RootCount}.cfg",
        tiers: &[Behavioral],
        bound_by: "tools/integration-test/tests/testo/subscription/unsupported_shapes.rs top_level_aggregate_subscription_is_refused_on_open, document_updates_subscription_is_refused_on_open, cursor_subscription_is_refused_on_open, encrypted_query_subscription_is_refused_on_open, underscore_collection_subscription_delivers_updates, unknown_underscore_subscription_is_refused_on_open, join_root_subscription_is_refused_on_open, underscore_collection_skips_another_collections_update, similarity_subscription_is_refused_on_open; tools/integration-test/tests/testo/subscription/root_transport.rs multiple_root_subscriptions_keep_plain_json_transport; crates/database/db/tests/stream/delivery_roots.rs unsupported_roots_send_one_graphql_error_then_complete_without_a_query; crates/surfaces/http/tests/subscription_root_routing.rs semantic_root_errors_keep_the_selected_subscription_on_sse",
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
];
