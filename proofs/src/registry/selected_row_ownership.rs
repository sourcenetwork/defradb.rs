use super::{Axis::*, Property, Tier::*};

pub(super) const CRATES: &str = "query";
pub(super) const PROPERTIES: &[Property] = &[Property {
    family: "Selected row ownership",
    name: "same_result, rejected_no_copy: filtering the borrowed row before taking it keeps every result and copies no rejected row",
    axis: Lean,
    anchor: "crates/engine/query/src/plan/select.rs next; crates/engine/query/src/runner/plan.rs doc_to_json_owned",
    model_ref: "SelectedRowOwnership (lake build)",
    tiers: &[Boundary],
    bound_by: "crates/engine/query/src/runner/plan_tests.rs owned_document_rendering_is_byte_identical; crates/engine/query/src/plan/select.rs rejected_rows_are_filtered_before_ownership_is_requested",
}];
