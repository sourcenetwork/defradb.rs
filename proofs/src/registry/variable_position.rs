use super::{Axis::*, Property, Tier::*};

pub(super) const CRATES: &str = "query";

pub(super) const PROPERTIES: &[Property] = &[
    Property {
        family: "Variable positions",
        name: "Declared types respect wrappers, defaults, nested commit links, aggregate enums and signature/journal directives",
        axis: Lean,
        anchor: "crates/engine/query/src/query_parse/variable_positions.rs compatible, Walk::value; crates/engine/query/src/query_parse/variable_positions_disabled.rs compatible, Walk::value",
        model_ref: "VariablePosition (lake build)",
        tiers: &[Boundary],
        bound_by: "crates/engine/query/src/runner/mod.rs the_browser_build_keeps_root_typename_and_omits_schema_introspection; crates/engine/query/src/query_parse/variable_position_tests.rs inline_array_comparisons_keep_the_native_scalar_types, journal_entry_directives_keep_the_native_boolean_position; crates/engine/query/src/query_parse/variable_positions_parity_tests.rs browser_operator_positions_match_every_native_operator_field, browser_object_positions_match_every_native_object_field",
    },
    Property {
        family: "Variable positions",
        name: "NoMistypedExecution: an incompatible declaration is rejected before execution",
        axis: Tla,
        anchor: "crates/engine/query/src/runner/executor.rs run_prepared; prepare.rs prepare_mutations; turn.rs run_turn_with_delegation; crates/engine/query/src/query_parse/variable_positions_disabled.rs Positions::field, Positions::collection_field, Positions::input_field",
        model_ref: "MC_VariablePosition_{Green,Red,Red_Prepare,Red_Turn,Red_RootCommit,Red_VersionCommit,Red_VersionCount,Red_CommitAggregate,Red_CommitSignature,Red_CommitGroup,Red_ArrayFilter,Red_JournalDirective}.cfg",
        tiers: &[Boundary],
        bound_by: "crates/engine/query/src/runner/mod.rs the_browser_build_keeps_root_typename_and_omits_schema_introspection; crates/engine/query/src/query_parse/variable_position_tests.rs inline_array_comparisons_keep_the_native_scalar_types, journal_entry_directives_keep_the_native_boolean_position; crates/engine/query/src/query_parse/variable_positions_parity_tests.rs browser_operator_positions_match_every_native_operator_field, browser_object_positions_match_every_native_object_field",
    },
];
