use super::{Axis, Property, Tier};

pub(super) const CRATES: &str = "query, integration-test";
const PLAN: &str = "crates/engine/query/src/planner/builder/mod.rs Planner::plan_with_index_info; crates/engine/query/src/planner/builder/index_methods.rs is_merged, Planner::try_select_index";
const CASE: &str = "tools/integration-test/tests/testo/index/ordered_union.rs branch_order_cannot_choose_the_first_row";

pub(super) const PROPERTIES: &[Property] = &[
    Property {
        family: "Ordering a union of index scans",
        name: "Ordering a union of index scans",
        axis: Axis::Lean,
        anchor: PLAN,
        model_ref: "OrderedUnion.noPrefix / keepPrefix / swap",
        tiers: &[Tier::Contract],
        bound_by: CASE,
    },
    Property {
        family: "Ordering a union of index scans",
        name: "INV_Order",
        axis: Axis::Tla,
        anchor: PLAN,
        model_ref:
            "MC_OrderedUnion_{Green,Red_Trust,Red_Repeat,Red_Reverse,Red_Early,Red_Skip}.cfg",
        tiers: &[Tier::Contract],
        bound_by: CASE,
    },
];
