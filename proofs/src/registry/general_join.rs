use super::{Axis::*, Property, Tier::*};

/// The crates this family's models cover.
pub(super) const CRATES: &str = "query (#3519)";

pub(super) const PROPERTIES: &[Property] = &[
    Property {
        family: "General joins",
        name: "every_parent_survives / only_matching_children / mismatched_child_is_absent - an arbitrary equality join keeps one parent row per parent, in order, and attaches only target documents whose complete key equals the parent key",
        axis: Lean,
        anchor: "crates/engine/query/src/planner/joins/general_join.rs Planner::apply_general_join; crates/engine/query/src/plan/general_join/node.rs GeneralJoinNode::build_cache, GeneralJoinNode::attach_children",
        model_ref: "GeneralJoin.every_parent_survives / only_matching_children / mismatched_child_is_absent",
        tiers: &[Contract],
        bound_by: "tools/integration-test/tests/testo/query/general_join.rs joins_two_collections_by_scalar_fields, applies_child_filter_order_and_limit, joins_on_multiple_fields, joins_on_doc_id_on_either_side, rejects_an_unknown_join_field",
    },
];
