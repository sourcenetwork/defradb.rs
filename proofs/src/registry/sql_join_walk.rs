use super::{Axis::*, Property, Tier::*};

pub(super) const CRATES: &str = "pg-compat";

pub(super) const PROPERTIES: &[Property] = &[
    Property {
        family: "SQL join frame walk",
        name: "INV_Frames / INV_FetchOrder / INV_Window / INV_Budget / INV_Progress / LIVE_Done: raw cursors remain in bounds, paths follow fetch order, and the walk stops at the window or input exhaustion",
        axis: Tla,
        anchor: "crates/database/pg-compat/src/handler/query_join.rs Frame, JoinWalker::descend, JoinWalker::backtrack, JoinWalker::advance, JoinWalker::window",
        model_ref: "MC_SqlJoinWalk_{Green,Red_DirtyChild,Red_IgnoreLimit,Red_NullOnRetry,Red_RepeatRow,Red_RetryNull,Red_StayPrimary}.cfg",
        tiers: &[Boundary],
        bound_by: "crates/database/pg-compat/src/handler/query_join.rs a_chained_clause_reads_its_key_from_the_previous_table, a_left_join_emits_an_unmatched_row_with_null_columns, sql_limit_visits_only_the_needed_database_join_paths",
    },
    Property {
        family: "SQL join frame walk",
        name: "step_lowers_cost / step_preserves_order / visits_prefix / window_rows / window_zero_no_visits: the abstract stack makes progress, consumes exactly the required eager-product prefix, and returns its legacy window",
        axis: Lean,
        anchor: "crates/database/pg-compat/src/handler/query_join.rs WalkOn::build, JoinWalker::advance, JoinWalker::backtrack, JoinWalker::window",
        model_ref: "SqlJoinWalk.index_order / step_lowers_cost / step_preserves_order / visits_prefix / window_rows / window_zero_no_visits",
        tiers: &[Contract],
        bound_by: "crates/database/pg-compat/src/handler/query_join.rs the_walk_matches_the_materialized_product, an_offset_skips_complete_paths_in_order, a_limit_stops_the_walk_after_its_rows, sql_limit_visits_only_the_needed_database_join_paths",
    },
];
