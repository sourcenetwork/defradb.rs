use super::{Axis, Property, Tier};

pub(super) const CRATES: &str = "query, integration-test";
const PLAN: &str = "crates/engine/query/src/plan/type_join/type_join_many/children.rs TypeJoinMany::scan_children_of, TypeJoinMany::build_grouped_array; crates/engine/query/src/runner/query/nested.rs QueryRunner::apply_relation_limits";
const CASE: &str = "tools/integration-test/tests/testo/query/one_to_many/with_group_page.rs each_parent_pages_complete_groups";

pub(super) const PROPERTIES: &[Property] = &[
    Property {
        family: "Complete child groups before paging",
        name: "Complete child groups before paging",
        axis: Axis::Lean,
        anchor: PLAN,
        model_ref: "GroupRelationPage.complete / ungrouped / lost_member",
        tiers: &[Tier::Behavioral],
        bound_by: CASE,
    },
    Property {
        family: "Complete child groups before paging",
        name: "INV_Members",
        axis: Axis::Tla,
        anchor: PLAN,
        model_ref: "MC_GroupRelationPage_{Green,Red_Ordered,Red_Unordered,Red_Mix,Red_Offset}.cfg",
        tiers: &[Tier::Behavioral],
        bound_by: CASE,
    },
];
