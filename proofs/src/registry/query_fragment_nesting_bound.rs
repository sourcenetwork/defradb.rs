use super::{Axis::*, Property, Tier::*};

/// The crates this family's models cover.
pub(super) const CRATES: &str = "query";

pub(super) const PROPERTIES: &[Property] = &[
    Property {
        family: "Query fragment nesting bound",
        name: "reach_le / walk_eq / walk_none_iff — the fragment walk never calls itself deeper than max_fragment_nesting and refuses exactly the fragment chains that do not fit the remaining depth",
        axis: Lean,
        anchor: "crates/engine/query/src/query_parse/limits.rs FragmentPath::check_nesting; crates/engine/query/src/query_parse/cursor.rs parse_cursor_wrapper, parse_page_info_selection, collect_fields; crates/engine/query/src/query_parse/selection_collection.rs SelectionCollector::collect; crates/engine/query/src/query_parse/fragment_depth.rs check_selected; crates/engine/query/src/subscription/root_fields.rs collect_root_fields",
        model_ref: "FragmentNesting.reach_le / walk_eq / walk_none_iff / off_by_one_accepts_too_deep",
        tiers: &[Contract],
        bound_by: "crates/engine/query/tests/integration/fragment_stack.rs a_long_fragment_chain_is_refused_on_a_small_stack, a_chain_at_the_default_limit_still_parses; crates/engine/query/src/query_parse/cursor.rs cursor_fragment_nesting_uses_the_active_path; crates/engine/query/src/query_parse/fragment_depth_tests.rs cursor_wrapper_and_page_info_use_separate_paths",
    },
    Property {
        family: "Query fragment nesting bound",
        name: "DepthWithinLimit — all three spread contexts share the same limit",
        axis: Tla,
        anchor: "crates/engine/query/src/query_parse/parser.rs parse_selection_to_selects; crates/engine/query/src/query_parse/cursor.rs parse_cursor_wrapper, parse_page_info_selection, collect_fields; crates/engine/query/src/query_parse/limits.rs FragmentPath::check_nesting",
        model_ref: "MC_CursorFragmentPath_{Green,Red_NoOrdinaryGuard,Red_NoCursorGuard,Red_NoPageInfoGuard}.cfg",
        tiers: &[Behavioral],
        bound_by: "crates/engine/query/src/query_parse/cursor.rs cursor_fragment_nesting_uses_the_active_path; tools/integration-test/tests/testo/cursor/fragment_path.rs cursor_nesting_uses_the_configured_limit",
    },
    Property {
        family: "Query fragment nesting bound",
        name: "ActiveNamesMatchPath — a returned fragment does not count against another path",
        axis: Tla,
        anchor: "crates/engine/query/src/query_parse/cursor.rs collect_fields; crates/engine/query/src/query_parse/limits.rs FragmentPath::insert, FragmentPath::remove",
        model_ref: "MC_CursorFragmentPath_{Green,Red_NoCursorPop,Red_NoPageInfoPop}.cfg",
        tiers: &[Behavioral],
        bound_by: "tools/integration-test/tests/testo/cursor/fragment_path.rs cursor_fragments_can_be_reused_on_separate_paths",
    },
];
