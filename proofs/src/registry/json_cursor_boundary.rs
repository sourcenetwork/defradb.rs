use super::{Axis, Property, Tier};

pub(super) const CRATES: &str = "query, integration-test";
const PLAN: &str = "crates/engine/query/src/planner/builder/cursor.rs expand_cursor_plan, configure_scan_for_cursor; crates/engine/query/src/plan/cursor.rs CursorNode::next_forward, CursorNode::populate_backward_buffer_slow";
const CASE: &str = "tools/integration-test/tests/testo/cursor/json_boundary.rs a_boolean_token_does_not_repeat_its_boundary, an_object_token_resumes_in_both_directions, multiple_json_leaves_still_make_one_row; crates/engine/query/src/plan/cursor.rs backward_last_before_stops_at_boundary";

pub(super) const PROPERTIES: &[Property] = &[
    Property {
        family: "JSON cursor document boundaries",
        name: "JSON cursor document boundaries",
        axis: Axis::Lean,
        anchor: PLAN,
        model_ref: "JsonCursorBoundary.resume / backwards",
        tiers: &[Tier::Contract],
        bound_by: CASE,
    },
    Property {
        family: "JSON cursor document boundaries",
        name: "INV_Resume",
        axis: Axis::Tla,
        anchor: PLAN,
        model_ref: "MC_JsonCursorBoundary_{Green,Red_Bound,Red_Scalar,Red_Reject,Red_Leaf,Red_Before,Red_Probe}.cfg",
        tiers: &[Tier::Contract],
        bound_by: CASE,
    },
];
