use super::{Axis::*, Property, Tier::*};

pub(super) const CRATES: &str = "schema, query, storage, db (#3647)";

pub(super) const PROPERTIES: &[Property] = &[
    Property {
        family: "View laws (#3647 stage 1)",
        name: "net_any_all / net_first_fn / net_other_fn / rows_cover / reads_other_not_single / combine_all_iff / coarsen_union",
        axis: Lean,
        anchor: "crates/engine/query/src/plan/lens_node.rs LensNode; crates/engine/query/src/plan/groupby/node.rs generate_key; crates/foundation/lens/src/shared_state.rs net_shared_state, pipeline_scope; crates/engine/query/src/view_shape.rs QueryShape::of, QueryShape::scope; crates/database/views/src/grouping/mod.rs combine, scope_of",
        model_ref: "ViewInputScope (lake build)",
        tiers: &[Boundary],
        bound_by: "",
    },
    Property {
        family: "View laws (#3647 stage 1)",
        name: "beats_trans / beats_total / choose_same_members / string_order_differs",
        axis: Lean,
        anchor: "crates/database/views/src/single/winner.rs choose_head; crates/building-blocks/crdt/src/field/lww.rs LwwField; crates/engine/storage/src/backends/regolith/merge/head_set.rs fold",
        model_ref: "ViewHeadChoice (lake build)",
        tiers: &[Boundary],
        bound_by: "",
    },
    Property {
        family: "View laws (#3647 stage 1)",
        name: "partial_exact / fold_perm / zero_identity / run_exact / split_delta",
        axis: Lean,
        anchor: "crates/engine/storage/src/backends/regolith/merge/mod.rs counter_i64, add_legacy, DefraMergeOperator::partial_merge, DefraMergeOperator::full_merge; crates/database/views/src/single/winner.rs serve_winner",
        model_ref: "ViewCounters (lake build)",
        tiers: &[Boundary],
        bound_by: "",
    },
    Property {
        family: "View laws (#3647 stage 1)",
        name: "full_lt_trans / full_total / full_keeps / sorted_unique / page_after_sort / stop_early_in_full_order / lens_same_output / single_any_order / every_related_list_is_found / red_lookup_by_id_misses_self_references",
        axis: Lean,
        anchor: "crates/engine/query/src/plan/orderby.rs OrderByNode::compare_docs_static; crates/engine/query/src/plan/type_join/type_join_many/children.rs order_children, scan_children_of; crates/engine/query/src/planner/view_source.rs Planner::view_source_select, Planner::related, break_ties; crates/engine/query/src/planner/joins/child_plan.rs Planner::resolve_relation_target_collection; crates/engine/query/src/runner/view_order.rs QueryRunner::view_orders; crates/database/views/src/single/sources.rs source_groups; crates/engine/query/src/plan/view_rows.rs ViewRowsNode; crates/engine/query/src/plan/lens_node.rs LensNode",
        model_ref: "ViewOutputOrder (lake build)",
        tiers: &[Boundary],
        bound_by: "",
    },
    Property {
        family: "View laws (#3647 stage 1)",
        name: "arrival_order_never_shows / storage_mode_never_shows / rows_have_own_keys / stack_same / one_row_needs_no_sort / all_inner_keeps_order",
        axis: Lean,
        anchor: "crates/engine/query/src/plan/row_key.rs RowKey, RowKeys::group_of, RowKeys::next_key; crates/engine/query/src/plan/orderby.rs OrderByNode::compare_docs_static; crates/engine/query/src/planner/view_source.rs Planner::view_source_select, Planner::rows_by; crates/engine/query/src/runner/view_order.rs QueryRunner::view_orders; crates/engine/query/src/plan/cached_view_fetcher.rs CachedViewFetcher",
        model_ref: "ViewRowOrder (lake build)",
        tiers: &[Boundary],
        bound_by: "",
    },
    Property {
        family: "View laws (#3647 stage 1)",
        name: "parse_print_storage / check_refuses / toIs_ofIs / no_query_refused_same / defaults_do_not_sync / received_stores_nothing / dagless_is_shorthand / dagless_refused_iff / dagless_not_roundtrip / carry_ignores_parent / arrive_copies / patch_survives_rearrival / patch_survives_activation",
        axis: Lean,
        anchor: "crates/foundation/schema/src/view_settings.rs ViewStorage, ViewHeadMerge, ViewSourceRetention, ViewSetting; crates/engine/query/src/sdl_parse/fields.rs view_storage; crates/foundation/schema/src/collection.rs CollectionVersion, view_storage, is_active; crates/foundation/schema/src/definition_validation/global_validators.rs validate_collection_materialized, validate_materialized_has_no_policy, validate_view_settings_on_views; crates/database/db/src/merge/merge_handler/definition.rs active_view_settings, process_collection_definition_delta_merge",
        model_ref: "ViewSettings (lake build)",
        tiers: &[Boundary],
        bound_by: "tools/integration-test/tests/testo/view/settings/dagless.rs; tools/integration-test/tests/testo/net/sync/collection_version/view_materialization.rs a_views_first_synced_version_is_on_demand",
    },
];
