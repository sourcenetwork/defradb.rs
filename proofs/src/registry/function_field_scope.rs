use super::{Axis::*, Property, Tier::*};

pub(super) const CRATES: &str = "query";

pub(super) const PROPERTIES: &[Property] = &[
    Property {
        family: "Computed query pages",
        name: "INV_Index / INV_Average / INV_Explain",
        axis: Tla,
        anchor: "crates/engine/query/src/planner/builder/mod.rs Planner::plan_with_index_info; crates/engine/query/src/plan/aggregate/target_items.rs select_target_items; crates/engine/query/src/runner/explain/execute.rs",
        model_ref: "MC_ComputedPage_{Green,Red_Index,Red_Average,Red_Explain}.cfg",
        tiers: &[Behavioral, Boundary],
        bound_by: "tools/integration-test/tests/testo/issues/t_3516/relation.rs a_relation_filter_decides_on_a_policy_collections_computed_value, a_relation_aggregate_decides_on_a_policy_collections_computed_value",
    },
    Property {
        family: "Computed query pages",
        name: "rejected_prefix_preserves_page / null_preserves_average_page",
        axis: Lean,
        anchor: "crates/engine/query/src/planner/builder/mod.rs Planner::plan_with_index_info; crates/engine/query/src/plan/aggregate/target_items.rs select_target_items",
        model_ref: "QueryFunctionFields (lake build)",
        tiers: &[Behavioral, Boundary],
        bound_by: "tools/integration-test/tests/testo/issues/t_3516/relation.rs a_relation_filter_decides_on_a_policy_collections_computed_value, a_relation_aggregate_decides_on_a_policy_collections_computed_value",
    },
    Property {
        family: "Function-field scope preserves NAC",
        name: "INV_StageMatchesLastWrite / INV_FilterDecision / INV_HiddenNoWrite",
        axis: Tla,
        anchor: "crates/engine/query/src/runner/prepare_fetcher.rs PreparationFetcher::get_all, PreparationFetcher::get_by_ids; crates/engine/query/src/runner/prepare.rs QueryRunner::prepare_mutations_under",
        model_ref: "MC_QueryFunctionFields_{Green,Red_StagedTarget,Red_PredicateIgnored,Red_HiddenWrite}.cfg",
        tiers: &[Behavioral, Boundary],
        bound_by: "tools/integration-test/tests/testo/issues/t_3516.rs a_later_mutation_filters_on_a_staged_function_field, a_policy_doc_id_update_decides_its_function_filter_in_preparation",
    },
    Property {
        family: "Function-field scope preserves NAC",
        name: "joined_input_unchanged / partition_preserves",
        axis: Lean,
        anchor: "crates/engine/query/src/plan/function_field.rs stored_document, extend_mapping; crates/engine/query/src/runner/plan.rs partition_conditions",
        model_ref: "QueryFunctionFields (lake build)",
        tiers: &[Behavioral, Boundary],
        bound_by: "crates/engine/query/src/plan/function_field.rs stored_input_excludes_rendered_columns_and_keeps_foreign_keys; tools/integration-test/tests/testo/issues/t_3516/projection.rs selecting_a_join_does_not_change_the_guest_input",
    },
    Property {
        family: "Function-field scope preserves NAC",
        name: "INV_Guard / INV_Value / INV_Once",
        axis: Tla,
        anchor: "crates/engine/query/src/runner/scoped_fetcher.rs ScopedFetcher::computing, ScopedFetcher::compute_function_fields; crates/engine/query/src/runner/prepare.rs QueryRunner::prepare_mutations_under",
        model_ref: "MC_FunctionFieldScope_{Green,Red_Guard,Red_Scope,Red_Replay}.cfg",
        tiers: &[Behavioral, Boundary],
        bound_by: "crates/engine/query/src/runner/scoped_fetcher_tests.rs function_scoping_keeps_the_collection_backstop; tools/integration-test/tests/testo/issues/t_3516/nac.rs a_collection_reader_computes_functions_without_a_node_wide_grant; tools/integration-test/tests/testo/issues/t_3516/sandbox.rs a_fuel_trap_does_not_commit_the_selected_update",
    },
    Property {
        family: "Function-field scope preserves NAC",
        name: "guard_preserved / denied / unreferenced / forwards / cid_aliases / canonical_idempotent",
        axis: Lean,
        anchor: "crates/engine/query/src/runner/scoped_fetcher.rs ScopedFetcher::computing, ScopedFetcher::compute_function_fields; crates/engine/query/src/sdl_parse/fields.rs parse_field_directives",
        model_ref: "FunctionFieldScope (lake build)",
        tiers: &[Boundary],
        bound_by: "",
    },
];
