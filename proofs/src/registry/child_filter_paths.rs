use super::{Axis::*, Property, Tier::*};

/// The query planner supplies private joins for each nested predicate.
pub(super) const CRATES: &str = "query";

pub(super) const PROPERTIES: &[Property] = &[
    Property {
        family: "Child filter paths",
        name: "HiddenMatch / ProjectedMatch / RejectMiss / JsonStop / SelectedKeys / PrivateTail — match the complete path for each child without changing its projection",
        axis: Tla,
        anchor: "crates/engine/query/src/planner/joins/sub_joins.rs Planner::apply_relation_sub_joins; crates/engine/query/src/planner/joins/selection_join.rs Planner::apply_selection_relation_join; crates/engine/query/src/planner/joins/relation_paths.rs Planner::relation_filter_paths",
        model_ref: "ChildFilterPaths_{Green,Red_*}.cfg",
        tiers: &[Contract],
        bound_by: "tools/integration-test/tests/testo/query/one_to_many/with_child_filter_paths.rs",
    },
    Property {
        family: "Child filter paths",
        name: "stop / answer / private_slot / first_hop_misses — stop at JSON, retain all siblings of a witness and keep the match independent of the author projection",
        axis: Lean,
        anchor: "crates/engine/query/src/planner/joins/sub_joins.rs Planner::apply_relation_sub_joins; crates/engine/query/src/planner/joins/selection_join.rs Planner::apply_selection_relation_join; crates/engine/query/src/planner/joins/relation_paths.rs Planner::relation_filter_paths",
        model_ref: "ChildFilterPaths.stop / answer / private_slot / first_hop_misses",
        tiers: &[Contract],
        bound_by: "tools/integration-test/tests/testo/query/one_to_many/with_child_filter_paths.rs",
    },
];
