use super::{Axis::*, Property, Tier::*};

pub(super) const CRATES: &str = "query";

pub(super) const PROPERTIES: &[Property] = &[
    Property {
        family: "Variable positions",
        name: "CommitOperatorParity / ScalarOperatorParity",
        axis: Tla,
        anchor: "crates/engine/query/src/query_parse/variable_positions_disabled.rs Positions::input_field",
        model_ref: "MC_VariablePosition_Operator_*.cfg",
        tiers: &[Boundary],
        bound_by: "crates/engine/query/src/query_parse/variable_position_tests.rs commit_positions_match_the_native_schema, inline_array_comparisons_keep_the_native_scalar_types; crates/engine/query/src/query_parse/variable_positions_parity_tests.rs browser_operator_positions_match_every_native_operator_field",
    },
    Property {
        family: "Variable positions",
        name: "VariablePosition.commit_field_name_has_no_pattern_position / builtin_filter_position_wins",
        axis: Lean,
        anchor: "crates/engine/query/src/query_parse/variable_positions_disabled.rs Positions::input_field",
        model_ref: "VariablePosition (lake build)",
        tiers: &[Boundary],
        bound_by: "crates/engine/query/src/query_parse/variable_position_tests.rs commit_positions_match_the_native_schema, inline_array_comparisons_keep_the_native_scalar_types",
    },
    Property {
        family: "Variable positions",
        name: "VariablePosition.relative_keys_separate_sets / chunk_does_not_shadow_parent / unrelated_chunk_excluded / inline_order_ignores_wire_collision",
        axis: Lean,
        anchor: "crates/engine/query/src/schema_targets.rs RelationNames::lookup, similarity_targets; crates/engine/query/src/query_parse/variable_positions_disabled.rs Positions::selector_input, Walk::argument",
        model_ref: "VariablePosition (lake build)",
        tiers: &[Boundary],
        bound_by: "crates/engine/query/src/query_parse/variable_position_tests.rs cyclic_sets_keep_their_own_variable_positions, chunk_and_delimited_selectors_keep_native_variable_positions, colliding_selector_names_keep_their_argument_context; tools/integration-test/tests/testo/query/aggregate_introspection.rs relative_relation_ids_are_local_to_each_set",
    },
    Property {
        family: "Variable positions",
        name: "VariablePosition.meta_positions_refuse_mismatches; declared types respect wrappers, defaults, nested commit links, aggregate enums and signature/journal directives",
        axis: Lean,
        anchor: "crates/engine/query/src/query_parse/variable_positions.rs compatible, Walk::value; crates/engine/query/src/query_parse/variable_positions_disabled.rs compatible, Walk::value",
        model_ref: "VariablePosition (lake build)",
        tiers: &[Boundary],
        bound_by: "crates/engine/query/src/runner/mod.rs the_browser_build_keeps_root_typename_and_omits_schema_introspection; crates/engine/query/src/query_parse/variable_position_tests.rs inline_array_comparisons_keep_the_native_scalar_types, journal_entry_directives_keep_the_native_boolean_position; crates/engine/query/src/query_parse/variable_positions_parity_tests.rs browser_operator_positions_match_every_native_operator_field, browser_object_positions_match_every_native_object_field; crates/engine/query/src/runner/browser_validation_tests.rs unselected_meta_fields_validate_variable_positions",
    },
    Property {
        family: "Variable positions",
        name: "NoMistypedExecution: an incompatible declaration is rejected before execution",
        axis: Tla,
        anchor: "crates/engine/query/src/runner/executor.rs run_prepared; prepare.rs prepare_mutations; turn.rs run_turn_with_delegation; crates/engine/query/src/query_parse/variable_positions_disabled.rs Positions::field, Positions::collection_field, Positions::input_field",
        model_ref: "MC_VariablePosition_{Green,Red,Red_Prepare,Red_Turn,Red_RootCommit,Red_VersionCommit,Red_VersionCount,Red_CommitAggregate,Red_CommitSignature,Red_CommitGroup,Red_ArrayFilter,Red_JournalDirective,Red_MetaArgument,Red_MetaNestedArgument,Red_MetaDirective}.cfg",
        tiers: &[Boundary],
        bound_by: "crates/engine/query/src/runner/mod.rs the_browser_build_keeps_root_typename_and_omits_schema_introspection; crates/engine/query/src/query_parse/variable_position_tests.rs inline_array_comparisons_keep_the_native_scalar_types, journal_entry_directives_keep_the_native_boolean_position; crates/engine/query/src/query_parse/variable_positions_parity_tests.rs browser_operator_positions_match_every_native_operator_field, browser_object_positions_match_every_native_object_field; crates/engine/query/src/runner/browser_validation_tests.rs unselected_meta_fields_validate_variable_positions",
    },
];
