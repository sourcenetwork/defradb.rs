use super::{Axis, Property, Tier};

pub(super) const CRATES: &str = "query, integration-test";
const PLAN: &str = "crates/engine/query/src/planner/index_selection/conditions.rs can_be_ordered_by_filtered_index, filtered_index_order_prefix; crates/engine/query/src/planner/index_selection/filter_to_scan.rs filter_to_index_scan";
const CASE: &str = "tools/integration-test/tests/testo/index/composite_in_order.rs reverse_membership_sorts_each_prefix_before_paging, reverse_membership_sorts_each_prefix_in_a_transaction, forward_membership_uses_index_order, unordered_membership_reads_each_operand_once, descending_composite_in_orders_each_matching_prefix_by_its_second_field; crates/engine/query/src/planner/index_selection/tests.rs reverse_membership_pages_wait_for_suffix_order";

pub(super) const PROPERTIES: &[Property] = &[
    Property {
        family: "Sort reverse membership suffixes before pagination",
        name: "Sort reverse membership suffixes before pagination",
        axis: Axis::Lean,
        anchor: PLAN,
        model_ref: "MembershipOrder.all_rows / page / first_page",
        tiers: &[Tier::Contract],
        bound_by: CASE,
    },
    Property {
        family: "Sort reverse membership suffixes before pagination",
        name: "INV_Order",
        axis: Axis::Tla,
        anchor: PLAN,
        model_ref: "MC_MembershipOrder_{Green,Red_Full,Red_Written,Red_Early,Red_Txn,Red_Unordered,Red_Offset}.cfg",
        tiers: &[Tier::Contract],
        bound_by: CASE,
    },
];
