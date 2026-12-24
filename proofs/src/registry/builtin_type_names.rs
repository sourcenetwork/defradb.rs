use super::{Axis::*, Property, Tier::*};

/// The crates this family's models cover.
pub(super) const CRATES: &str = "schema (#4303)";

pub(super) const PROPERTIES: &[Property] = &[Property {
    family: "Built-in type names",
    name: "refuses_new_reserved / accepts_unreserved / keeps_already_active — no collection becomes active under a built-in GraphQL type's name, by an add, a placeholder rename or an activation, any other name passes, and one already active under such a name keeps taking patches",
    axis: Lean,
    anchor: "crates/foundation/schema/src/definition_validation/reserved_names.rs is_reserved_collection_name; crates/foundation/schema/src/definition_validation/mod.rs reserved_name_errors; crates/foundation/schema/src/definition_validation/global_validators.rs validate_collection_name_reserved; crates/database/db/src/collection/ops/version.rs DB::stage_collection_version",
    model_ref: "BuiltinTypeNames.refuses_new_reserved / accepts_unreserved / keeps_already_active",
    tiers: &[Contract],
    bound_by: "tools/integration-test/tests/testo/collection_version/builtin_type_names.rs commit_collection_name_is_refused, scalar_collection_name_is_refused, lowercase_commit_fields_collection_name_is_refused, ordinary_collection_name_is_accepted, renaming_a_placeholder_to_a_built_in_name_is_refused",
}];
