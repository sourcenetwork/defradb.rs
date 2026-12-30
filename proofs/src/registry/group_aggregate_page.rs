use super::{Axis::*, Property, Tier::*};

/// The crates this family's models cover.
pub(super) const CRATES: &str = "query (#5723)";

pub(super) const PROPERTIES: &[Property] = &[Property {
    // Pure functions over a group's documents; the Rust side is exercised by
    // the testo scenarios tagged defra.query.simple.group.aggregate.order and
    // defra.query.simple.group.aggregate.nulls.
    family: "Group aggregate page",
    name: "insert_perm / sort_perm / insert_ordered / sort_ordered / first_comes_before_all / total_perm / order_alone_keeps_the_total / average_reads_values_only / missing_value_takes_no_place — an aggregate over a group pages its documents after putting them in order, loses and repeats none, and a document without a value takes no place in the page of an average",
    axis: Lean,
    anchor: "crates/engine/query/src/plan/aggregate/node.rs AggregateNode::filter_and_limit_docs, crates/engine/query/src/plan/aggregate/average.rs AverageNode::compute_average",
    model_ref: "GroupAggregatePage.insert_perm / sort_perm / insert_ordered / sort_ordered / first_comes_before_all / total_perm / order_alone_keeps_the_total / average_reads_values_only / missing_value_takes_no_place",
    tiers: &[Contract],
    bound_by: "tools/integration-test/tests/testo/query/simple/with_group_aggregate_order.rs an_aggregate_over_a_group_takes_the_first_in_order, aggregates_over_one_group_keep_their_own_order, an_average_over_a_group_leaves_out_documents_without_a_value_before_the_page, a_document_without_a_value_takes_a_place_in_the_page_of_a_sum",
}];
