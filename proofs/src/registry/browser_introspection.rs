use super::{Axis::*, Property, Tier::*};

pub(super) const CRATES: &str = "query";

pub(super) const PROPERTIES: &[Property] = &[
    Property {
        family: "Browser introspection",
        name: "INV_Validated / INV_NoFalseRefusal / INV_DepthOnce / INV_ExpandedOnce / INV_IncludedVisible",
        axis: Tla,
        anchor: "crates/engine/query/src/runner/introspection_disabled.rs execute, execute_inner, validate_conditions, included; crates/engine/query/src/runner/introspection_disabled/document.rs validate; crates/engine/query/src/query_parse/fragment_depth.rs check",
        model_ref: "MC_BrowserIntrospection_*.cfg",
        tiers: &[Boundary],
        bound_by: "crates/engine/query/src/runner/browser_validation_tests.rs documents_are_validated_before_inclusion_or_selection, directive_defaults_do_not_replace_supplied_invalid_values, skipped_fragments_do_not_hide_included_occurrences; crates/engine/query/src/runner/introspection_disabled/execution_tests.rs shared_fragments_are_expanded_once; crates/engine/query/src/query_parse/fragment_depth_tests.rs shared_fragment_bodies_are_summarized_once, fields_do_not_consume_fragment_depth, a_deeper_shared_path_is_not_hidden",
    },
    Property {
        family: "Browser introspection",
        name: "BrowserIntrospection.invalid_never_defaults / supplied_wins / absent_uses_default / fields_do_not_count / fragments_count / deeper_branch_preserved / remember_idempotent / remembered_count_bounded / skipped_does_not_hide / scalar_children_refused / unknown_operation_refused",
        axis: Lean,
        anchor: "crates/engine/query/src/runner/introspection_disabled.rs execute, execute_inner, validate_conditions, included; crates/engine/query/src/runner/introspection_disabled/document.rs validate; crates/engine/query/src/query_parse/fragment_depth.rs check",
        model_ref: "BrowserIntrospection (lake build)",
        tiers: &[Boundary],
        bound_by: "crates/engine/query/src/runner/browser_validation_tests.rs documents_are_validated_before_inclusion_or_selection, directive_defaults_do_not_replace_supplied_invalid_values, skipped_fragments_do_not_hide_included_occurrences; crates/engine/query/src/query_parse/fragment_depth_tests.rs fields_do_not_consume_fragment_depth, a_deeper_shared_path_is_not_hidden",
    },
];
