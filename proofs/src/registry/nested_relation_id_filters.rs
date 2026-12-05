use super::{Axis::*, Property, Tier::*};

/// The crates this family's models cover.
pub(super) const CRATES: &str = "query";

pub(super) const PROPERTIES: &[Property] = &[
    Property {
        family: "Nested relation ID filters",
        name: "NestedRelationIdFilter.scan_never_drops_a_match / answer_is_full_filter / pruning_an_or_branch_loses_a_match",
        axis: Lean,
        anchor: "crates/engine/query/src/mapper/filter/secondary_id.rs without_secondary_relation_ids; crates/engine/query/src/planner/builder/filter_prep.rs prepare_filter",
        model_ref: "NestedRelationIdFilter (lake build)",
        tiers: &[Boundary],
        bound_by: "tools/integration-test/tests/testo/query/one_to_one/with_filter_nested_secondary_relation_id.rs or_with_secondary_relation_id_and_sibling_matches_either",
    },
    Property {
        family: "Nested relation ID filters",
        name: "NestedRelationIdFilter.nested_selection_after_lookup",
        axis: Lean,
        anchor: "crates/engine/query/src/planner/joins/child_plan.rs build_relation_child_plan; crates/engine/query/src/planner/joins/sub_joins.rs apply_relation_sub_joins",
        model_ref: "NestedRelationIdFilter (lake build)",
        tiers: &[Boundary],
        bound_by: "tools/integration-test/tests/testo/query/one_to_one/with_filter_nested_secondary_relation_id.rs nested_selection_resolves_secondary_ids_before_filtering",
    },
    Property {
        family: "Nested relation ID filters",
        name: "NestedSelectionRelationId.ExactSelection",
        axis: Tla,
        anchor: "crates/engine/query/src/planner/joins/sub_joins.rs apply_relation_sub_joins",
        model_ref: "NestedSelectionRelationId_Green.cfg / NestedSelectionRelationId_Red.cfg",
        tiers: &[Boundary],
        bound_by: "tools/integration-test/tests/testo/query/one_to_one/with_filter_nested_secondary_relation_id.rs nested_selection_resolves_secondary_ids_before_filtering",
    },
];
