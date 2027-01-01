use super::{Axis::*, Property, Tier::*};

/// The crate that renders predicate inputs and projects the joined result.
pub(super) const CRATES: &str = "query";

pub(super) const PROPERTIES: &[Property] = &[
    Property {
        family: "Root filter projection",
        name: "ListMatch / ObjectMatch / AliasMatch / LaterWitness / Controls / AllSiblings / NoHelpers / SelectedKeys / AliasKeys / PrivateJoin / ChildValidation — changing nested output keeps root membership, sibling lists, selected names and child validation intact",
        axis: Tla,
        anchor: "crates/engine/query/src/planner/joins/child_mapping.rs retain_root_filter_inputs; crates/engine/query/src/planner/joins/sub_joins.rs Planner::apply_relation_sub_joins; crates/engine/query/src/planner/joins/child_plan.rs Planner::build_relation_child_plan; crates/engine/query/src/mapper/filter/eval_relation.rs Filter::eval_relation_conditions_at_depth; crates/engine/query/src/document/mapping.rs DocumentMapping::score_output_index; crates/engine/query/src/runner/query/relation_aggregate.rs QueryRunner::compute_relation_aggregates; crates/engine/query/src/runner/query/nested.rs RelationProjection::collect, RelationProjection::project",
        model_ref: "RootFilterProjection_{Green,Red_*}.cfg",
        tiers: &[Contract],
        bound_by: "tools/integration-test/tests/testo/query/one_to_many/with_root_filter_projection.rs; tools/integration-test/tests/testo/query/bm25/relation_paths.rs a_score_named_content_preserves_the_root_match; crates/engine/query/src/planner/joins/relation_paths_tests.rs inherited_title_does_not_bypass_unknown_child_field_validation",
    },
    Property {
        family: "Root filter projection",
        name: "membership / public_keys / change_projection / missing_key_loses_match — any sibling can qualify the root and only requested keys survive",
        axis: Lean,
        anchor: "crates/engine/query/src/planner/joins/child_mapping.rs retain_root_filter_inputs; crates/engine/query/src/mapper/filter/eval_relation.rs Filter::eval_relation_conditions_at_depth; crates/engine/query/src/runner/query/nested.rs RelationProjection::collect, RelationProjection::project",
        model_ref: "RootFilterProjection.membership / public_keys / change_projection / missing_key_loses_match",
        tiers: &[Contract],
        bound_by: "tools/integration-test/tests/testo/query/one_to_many/with_root_filter_projection.rs",
    },
];
