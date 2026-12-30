use super::{Axis, Property, Tier};

pub(super) const CRATES: &str = "query, integration-test";
const PLAN: &str = "crates/engine/query/src/runner/query/nested.rs QueryRunner::apply_relation_limits, RelationWindow::collect, RelationWindow::apply; crates/engine/query/src/planner/joins/child_plan.rs Planner::build_relation_child_plan; crates/engine/query/src/query_parse/parser.rs push_unique, same_relation_arguments";
const CASE: &str = "tools/integration-test/tests/testo/query/one_to_many_to_many/pages.rs each_book_pages_its_own_chapters, a_book_page_does_not_change_the_count_or_the_chapter_page, a_single_parent_can_also_hold_a_paged_list, a_zero_limit_keeps_all_matches_for_the_deferred_page, repeated_pages_share_their_child_projection, an_exact_repeat_under_a_single_parent_takes_one_page, conflicting_pages_require_distinct_response_keys";

pub(super) const PROPERTIES: &[Property] = &[
    Property {
        family: "Deferred windows on ordinary relation lists",
        name: "Deferred windows on ordinary relation lists",
        axis: Axis::Lean,
        anchor: PLAN,
        model_ref: "NestedListWindow.perRow / once / unbounded / pastEnd / shared / conflict",
        tiers: &[Tier::Behavioral],
        bound_by: CASE,
    },
    Property {
        family: "Deferred windows on ordinary relation lists",
        name: "INV_Page",
        axis: Axis::Tla,
        anchor: PLAN,
        model_ref:
            "MC_NestedListWindow_{Green,Red_Flat,Red_Early,Red_Twice,Red_Shared,Red_Outer,Red_Zero,Red_Repeat,Red_Overwrite,Red_Conflict}.cfg",
        tiers: &[Tier::Behavioral],
        bound_by: CASE,
    },
];
