use super::{Axis::*, Property, Tier::*};

/// Ordinary grouping on a to-one relation.
pub(super) const CRATES: &str = "query";

pub(super) const PROPERTIES: &[Property] = &[
    Property {
        family: "Relation group key",
        name: "RejectMany / Lookup / Simple / Available / Partition / Together / Orphans / Multipart / Selection — both ordinary plans group by the stored or reverse-looked-up ID without adding it to the response",
        axis: Tla,
        anchor: "crates/engine/query/src/mapper/types.rs GroupBy::resolved_fields, Select::secondary_group_relations, Select::needs_group_join; crates/engine/query/src/runner/query/select.rs execute_select_attempt; crates/engine/query/src/runner/explain/select.rs explain_select; crates/engine/query/src/runner/explain/execute.rs execute_validated_select_with_metrics; crates/engine/query/src/runner/plan.rs build_mapping, build_plan; crates/engine/query/src/planner/builder/scan_setup.rs build_scan_setup; crates/engine/query/src/planner/joins/secondary_id.rs apply_secondary_id_joins; crates/engine/query/src/planner/builder/groupby.rs apply_groupby_ordering_limit",
        model_ref: "RelationGroupKey_{Green,Red_*}.cfg",
        tiers: &[Contract],
        bound_by: "tools/integration-test/tests/testo/query/one_to_many/with_group_relation_identity.rs; crates/engine/query/src/runner/plan_validation.rs group_by_array_relation_returns_go_mapper_error",
    },
    Property {
        family: "Relation group key",
        name: "spelling / reject_many / projection / membership — resolve either spelling at any position, reject lists and ignore the displayed name",
        axis: Lean,
        anchor: "crates/engine/query/src/mapper/types.rs GroupBy::resolved_fields; crates/engine/query/src/runner/plan.rs build_mapping, build_plan; crates/engine/query/src/planner/builder/groupby.rs apply_groupby_ordering_limit",
        model_ref: "RelationGroupKey.spelling / reject_many / projection / membership",
        tiers: &[Contract],
        bound_by: "tools/integration-test/tests/testo/query/one_to_many/with_group_relation_identity.rs; crates/engine/query/src/runner/plan_validation.rs group_by_array_relation_returns_go_mapper_error",
    },
];
