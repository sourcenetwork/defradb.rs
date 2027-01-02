use super::{Axis::*, Property, Tier::*};

/// The crates this family's models cover.
pub(super) const CRATES: &str = "schema (#4303)";

pub(super) const PROPERTIES: &[Property] = &[Property {
    family: "Built-in type names",
    name: "refuses_new_reserved / accepts_unreserved / keeps_already_active / add_if_missing_keeps / activation_refuses_any_new_reserved / restore_accepts — no client makes a collection newly active under a built-in GraphQL type's name, by an add, a placeholder rename or an activation under either name it serves, an import restores what its backup records, any other name passes, and one already active under such a name keeps taking patches and is kept by an add that only adds the missing",
    axis: Lean,
    anchor: "crates/foundation/schema/src/definition_validation/reserved_names.rs is_reserved_collection_name; crates/foundation/schema/src/definition_validation/mod.rs reserved_name_errors; crates/foundation/schema/src/kept.rs KeptCollections::holds_concrete; crates/foundation/schema/src/definition_validation/global_validators.rs validate_collection_name_reserved; crates/database/db/src/collection/ops/version.rs DB::stage_collection_version",
    model_ref: "BuiltinTypeNames.refuses_new_reserved / accepts_unreserved / keeps_already_active / add_refuses_without_if_missing / add_if_missing_keeps / add_if_missing_refuses_unheld / activation_refuses_any_new_reserved / activation_accepts / restore_accepts",
    tiers: &[Contract],
    bound_by: "tools/integration-test/tests/testo/collection_version/builtin_type_names.rs commit_collection_name_is_refused, scalar_collection_name_is_refused, lowercase_commit_fields_collection_name_is_refused, ordinary_collection_name_is_accepted, view_under_a_built_in_name_is_refused, view_embedding_a_built_in_name_is_refused, renaming_a_placeholder_to_a_built_in_name_is_refused, making_a_built_in_named_placeholder_concrete_is_refused, activating_a_version_defining_a_built_in_name_is_refused; crates/surfaces/http/tests/integration/reserved_type_names.rs a_refused_patch_is_unprocessable, a_refused_activation_is_a_bad_request; crates/database/db/tests/collection/if_missing/reserved_name.rs; crates/database/db/tests/collection/version.rs a_collection_from_before_switches_between_its_own_versions, activating_a_reserved_name_the_node_does_not_serve_is_refused, restoring_a_collection_from_before_activates_it, restoring_over_another_collection_under_a_reserved_name_is_refused",
}];
