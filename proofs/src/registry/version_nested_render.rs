use super::{Axis::*, Property, Tier::*};

/// The crates this family's models cover.
pub(super) const CRATES: &str = "query (#4304)";

pub(super) const PROPERTIES: &[Property] = &[Property {
    family: "Version nested rendering",
    name: "render_keeps_shared_depth / render_within_selection / render_within_data / capped_loses_a_level — `_version` renders a nested selection as deep as both the selection and the commit data go, never deeper than either, where the renderer before #4304 stopped after one nested level",
    axis: Lean,
    anchor: "crates/engine/query/src/runner/commits/rendering.rs QueryRunner::render_commit, QueryRunner::render_commit_nested, QueryRunner::render_nested, QueryRunner::render_nested_object",
    model_ref: "VersionNestedRender.render_keeps_shared_depth / render_within_selection / render_within_data / capped_loses_a_level",
    tiers: &[Contract],
    bound_by: "tools/integration-test/tests/testo/query/simple/with_version_nested.rs version_renders_selections_nested_in_heads_and_links, version_filters_and_aliases_a_nested_selection_at_its_own_level, version_renders_a_missing_nested_signature_as_null, version_renders_the_commit_signature, version_orders_a_nested_selection_and_names_its_type",
}];
