use super::{Axis::*, Property, Tier::*};

/// The crate that joins, orders and renders each publisher.
pub(super) const CRATES: &str = "query";

pub(super) const PROPERTIES: &[Property] = &[
    Property {
        family: "One-to-one chain ordering",
        name: "Outer / Hidden / Partial / Leaf / Cache / Scalar / OneHop / Direction / Page / BookHidden / AuthorHidden / NameHidden / Keep — synthetic and selected joins supply the right sort key before paging, and projection does not leak it",
        axis: Tla,
        anchor: "crates/engine/query/src/planner/joins/selection.rs order_paths, collect_synthetic_order_selects; crates/engine/query/src/planner/joins/child_mapping.rs enrich_child_scan_mapping_from_order_by; crates/engine/query/src/planner/joins/sub_joins.rs apply_relation_sub_joins; crates/engine/query/src/planner/joins/join_one.rs assemble_type_join_one; crates/engine/query/src/plan/orderby.rs get_field_value_static, traverse_nested_value; crates/engine/query/src/planner/builder/ordering_only.rs ordering_only_fields; crates/engine/query/src/runner/query/nested.rs execute_nested_select_with_planner; crates/engine/query/src/plan/limit.rs next",
        model_ref: "OrderChain_{Green,Red_*}.cfg",
        tiers: &[Contract],
        bound_by: "tools/integration-test/tests/testo/query/one_to_one_to_one/order_projection.rs publisher_only, publisher_only_reversed, book_only, author_id_only, aliased_relations_keep_only_the_requested_id, author_name, inverse_first_hop, scalar_and_one_hop",
    },
    Property {
        family: "One-to-one chain ordering",
        name: "forwarded / private_fields / materialized / same_page / projected — only missing sort fields are added, giving the same page with only the requested fields",
        axis: Lean,
        anchor: "crates/engine/query/src/planner/joins/selection.rs order_paths, collect_synthetic_order_selects; crates/engine/query/src/planner/joins/child_mapping.rs enrich_child_scan_mapping_from_order_by; crates/engine/query/src/planner/joins/sub_joins.rs apply_relation_sub_joins; crates/engine/query/src/planner/joins/join_one.rs assemble_type_join_one; crates/engine/query/src/plan/orderby.rs get_field_value_static, traverse_nested_value; crates/engine/query/src/planner/builder/ordering_only.rs ordering_only_fields; crates/engine/query/src/runner/query/nested.rs execute_nested_select_with_planner; crates/engine/query/src/plan/limit.rs next",
        model_ref: "OrderChain.forwarded / private_fields / materialized / same_page / projected",
        tiers: &[Contract],
        bound_by: "tools/integration-test/tests/testo/query/one_to_one_to_one/order_projection.rs publisher_only, publisher_only_reversed, book_only, author_id_only, aliased_relations_keep_only_the_requested_id, author_name, inverse_first_hop, scalar_and_one_hop",
    },
];
