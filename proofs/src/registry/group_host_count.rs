use super::{Axis::*, Property, Tier::*};

pub(super) const CRATES: &str = "query";

pub(super) const PROPERTIES: &[Property] = &[
    Property {
        family: "Group host count",
        name: "Retained / Resolved / Window / Answers / Plain — every GROUP host keeps its unselected key slots and counts distinct tuples only after member selection without changing plain counts",
        axis: Tla,
        anchor: "crates/engine/query/src/mapper/types.rs Select::secondary_member_keys, GroupBy::secondary_keys; crates/engine/query/src/planner/joins/secondary_id.rs Planner::apply_secondary_id_joins; crates/engine/query/src/planner/builder/scan_setup.rs Planner::build_scan_setup; crates/engine/query/src/planner/aggregates.rs Planner::add_aggregate_nodes; crates/engine/query/src/planner/builder/groupby.rs Planner::apply_groupby_ordering_limit; crates/engine/query/src/plan/aggregate/count.rs GroupCount::resolve, GroupCount::count; crates/engine/query/src/plan/aggregate/node.rs AggregateNode::next; crates/engine/query/src/plan/groupby/rendering.rs GroupByNode::compute_inline_aggregate",
        model_ref: "GroupHostCount_{Green,Red_*}.cfg",
        tiers: &[Contract],
        bound_by: "tools/integration-test/tests/testo/query/simple/with_group_count_groupby.rs",
    },
    Property {
        family: "Group host count",
        name: "duplicate / fresh / window — repeated tuples change only plain counts, new tuples add a group and offsets skip members before grouping",
        axis: Lean,
        anchor: "crates/engine/query/src/plan/aggregate/count.rs GroupCount::resolve, GroupCount::count; crates/engine/query/src/plan/groupby/rendering.rs GroupByNode::compute_inline_aggregate",
        model_ref: "GroupHostCount.duplicate / fresh / window",
        tiers: &[Contract],
        bound_by: "tools/integration-test/tests/testo/query/simple/with_group_count_groupby.rs",
    },
];
