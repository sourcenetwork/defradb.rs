use super::{Axis, Property, Tier};

pub(super) const CRATES: &str = "query, integration-test";
const PLAN: &str = "crates/engine/query/src/planner/joins/aggregate_joins.rs Planner::apply_aggregate_joins; crates/engine/query/src/planner/joins/sub_joins.rs Planner::apply_relation_sub_joins; crates/engine/query/src/plan/aggregate/count.rs CountOp::accumulate_from_group";
const CASE: &str = "tools/integration-test/tests/testo/query/one_to_many/nested_count.rs each_book_owns_its_chapter_count";

pub(super) const PROPERTIES: &[Property] = &[
    Property {
        family: "Nested relation counts",
        name: "Nested relation counts",
        axis: Axis::Lean,
        anchor: PLAN,
        model_ref: "NestedRelationCount.countsAll / perBook",
        tiers: &[Tier::Behavioral],
        bound_by: CASE,
    },
    Property {
        family: "Nested relation counts",
        name: "INV_Row",
        axis: Axis::Tla,
        anchor: PLAN,
        model_ref: "MC_NestedRelationCount_{Green,Red_Reuse,Red_Carry,Red_Display,Red_DropTarget,Red_Omit,Red_Null,Red_Leak,Red_Clobber}.cfg",
        tiers: &[Tier::Behavioral],
        bound_by: CASE,
    },
];
