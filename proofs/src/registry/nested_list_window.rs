use super::{Axis, Property, Tier};

pub(super) const CRATES: &str = "query, integration-test";
const PLAN: &str = "crates/engine/query/src/runner/query/nested.rs QueryRunner::apply_relation_limits, RelationWindow::collect, RelationWindow::apply; crates/engine/query/src/mapper/types.rs Limit::relation_bound; crates/engine/query/src/planner/joins/child_plan.rs Planner::build_relation_child_plan; crates/engine/query/src/planner/joins/selection.rs build_selection_join_info; crates/engine/query/src/query_parse/parser.rs push_unique, same_relation_arguments, same_aggregate_arguments";
const CASE: &str = "tools/integration-test/tests/testo/query/one_to_many_to_many/pages.rs each_book_pages_its_own_chapters, a_book_page_does_not_change_the_count_or_the_chapter_page, a_single_parent_can_also_hold_a_paged_list, a_zero_limit_keeps_all_matches_for_the_deferred_page, repeated_pages_share_their_child_projection, an_exact_repeat_under_a_single_parent_takes_one_page, conflicting_pages_require_distinct_response_keys; tools/integration-test/tests/testo/query/simple/with_group_limit_offset.rs query_simple_with_group_by_number_with_group_limit_and_offset; tools/integration-test/tests/testo/query/general_join.rs pages_each_parents_matches_once; tools/integration-test/tests/testo/query/one_to_many_multiple/with_count.rs query_one_to_many_multiple_with_count_on_multiple_joins";

pub(super) const PROPERTIES: &[Property] = &[
    Property {
        family: "Deferred windows on ordinary relation lists",
        name: "Deferred windows on ordinary relation lists",
        axis: Axis::Lean,
        anchor: PLAN,
        model_ref: "NestedListWindow.perRow / throughObject / once / unbounded / pastEnd / shared / conflict / reordered",
        tiers: &[Tier::Behavioral],
        bound_by: CASE,
    },
    Property {
        family: "Deferred windows on ordinary relation lists",
        name: "INV_Page",
        axis: Axis::Tla,
        anchor: PLAN,
        model_ref:
            "MC_NestedListWindow_{Green,Red_Flat,Red_Object,Red_Early,Red_Twice,Red_Group,Red_Shared,Red_Outer,Red_Zero,Red_Repeat,Red_Overwrite,Red_Conflict,Red_Shape}.cfg",
        tiers: &[Tier::Behavioral],
        bound_by: CASE,
    },
    Property {
        family: "Deferred windows on ordinary relation lists",
        name: "INV_Targets",
        axis: Axis::Tla,
        anchor: PLAN,
        model_ref: "MC_NestedListWindow_{Green,Red_Position,Red_Reuse,Red_Filter}.cfg",
        tiers: &[Tier::Behavioral],
        bound_by: CASE,
    },
    Property {
        family: "Deferred windows on ordinary relation lists",
        name: "NestedListWindow.bare",
        axis: Axis::Lean,
        anchor: "crates/engine/query/src/query_parse/parser.rs push_unique",
        model_ref: "NestedListWindow.bare",
        tiers: &[Tier::Contract],
        bound_by: "crates/engine/query/src/query_parse/projection_tests.rs repeated_scalars_preserve_unaliased_mutation_fields",
    },
    Property {
        family: "Deferred windows on ordinary relation lists",
        name: "INV_Bare",
        axis: Axis::Tla,
        anchor: "crates/engine/query/src/query_parse/parser.rs push_unique",
        model_ref: "MC_NestedListWindow_{Green,Red_FirstOnly,Red_Invent}.cfg",
        tiers: &[Tier::Behavioral],
        bound_by: "tools/integration-test/tests/testo/signature/client_signed.rs a_repeated_doc_id_keeps_the_unaliased_selection",
    },
];
