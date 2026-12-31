use super::{Axis, Property, Tier};

pub(super) const CRATES: &str = "query, integration-test";
const PLAN: &str = "crates/engine/query/src/planner/builder/scan_setup.rs Planner::build_scan_setup; crates/engine/query/src/mapper/filter/inspection.rs Filter::referenced_fields";
const CASE: &str = "tools/integration-test/tests/testo/query/simple/with_group_filter_inputs.rs group_predicates_do_not_require_a_member_projection";

pub(super) const PROPERTIES: &[Property] = &[
    Property {
        family: "Grouped predicates independent of output projection",
        name: "Grouped predicates independent of output projection",
        axis: Axis::Lean,
        anchor: PLAN,
        model_ref:
            "GroupFilterInputs.covered / predicate_preserved / reductions / missing_loses_match",
        tiers: &[Tier::Behavioral],
        bound_by: CASE,
    },
    Property {
        family: "Grouped predicates independent of output projection",
        name: "INV_Projection",
        axis: Axis::Tla,
        anchor: PLAN,
        model_ref:
            "MC_GroupFilterInputs_{Green,Red_Count,Red_Average,Red_Logical,Red_Right,Red_Leak}.cfg",
        tiers: &[Tier::Behavioral],
        bound_by: CASE,
    },
];
