use super::{Axis::*, Property, Tier::*};

pub(super) const CRATES: &str = "query";

pub(super) const PROPERTIES: &[Property] = &[
    Property {
        family: "Export directive",
        name: "A consumer uses this attempt's binding and a failed block leaves no writes",
        axis: Tla,
        anchor: "crates/engine/query/src/runner/export.rs execute_export_query, execute_export_mutations; crates/engine/query/src/runner/turn.rs run_turn_with_delegation",
        model_ref: "ExportDirective_{Green,Red_Order,Red_Fresh,Red_Atomic}.cfg",
        tiers: &[Behavioral],
        bound_by: "tools/integration-test/tests/testo/query/export_directive.rs mutations_see_their_own_exported_writes, ambiguous_exports_roll_back_the_whole_mutation, ambiguous_exports_roll_back_only_the_explicit_statement",
    },
    Property {
        family: "Export directive",
        name: "Exactly one projected occurrence binds its value",
        axis: Lean,
        anchor: "crates/engine/query/src/query_parse/export.rs capture, occurrences",
        model_ref: "ExportDirective.capture_iff",
        tiers: &[Behavioral],
        bound_by: "tools/integration-test/tests/testo/query/export_directive.rs exports_projected_aliases_to_later_query_fields, rejects_empty_malformed_duplicate_and_forward_exports, preserves_list_and_null_values",
    },
];
