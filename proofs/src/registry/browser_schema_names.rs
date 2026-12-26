use super::{Axis::*, Property, Tier::*};

pub(super) const CRATES: &str = "query";

pub(super) const PROPERTIES: &[Property] = &[
    Property {
        family: "Browser schema names",
        name: "KnownTypes / DeclaredPositions",
        axis: Tla,
        anchor: "crates/engine/query/src/query_parse/schema_names.rs input_names; crates/engine/query/src/runner/introspection_disabled.rs needs_collections; crates/engine/query/src/query_parse/variable_positions_disabled.rs Positions::filter_field, Positions::has_input_type",
        model_ref: "MC_BrowserSchemaNames_{Green,Red_Enum,Red_Nested,Red_Phantom}.cfg",
        tiers: &[Contract],
        bound_by: "crates/engine/query/src/query_parse/schema_names.rs browser_input_names_match_native_registration; crates/engine/query/src/runner/browser_validation_tests.rs registered_fragment_conditions_match_native; crates/engine/query/src/query_parse/variable_position_tests.rs undeclared_relation_ids_do_not_invent_positions; crates/engine/query/src/query_parse/variable_position_cache_tests.rs input_names_are_lazy_and_reused_within_one_positions_instance, input_names_are_not_shared_between_schema_views",
    },
    Property {
        family: "Browser schema names",
        name: "BrowserIntrospection.registered_condition_known / absent_relation_has_no_position",
        axis: Lean,
        anchor: "crates/engine/query/src/query_parse/schema_names.rs input_names; crates/engine/query/src/query_parse/variable_positions_disabled.rs Positions::filter_field, Positions::has_input_type",
        model_ref: "BrowserIntrospection.registered_condition_known / absent_relation_has_no_position",
        tiers: &[Contract],
        bound_by: "crates/engine/query/src/query_parse/schema_names.rs browser_input_names_match_native_registration; crates/engine/query/src/runner/browser_validation_tests.rs registered_fragment_conditions_match_native; crates/engine/query/src/query_parse/variable_position_tests.rs undeclared_relation_ids_do_not_invent_positions; crates/engine/query/src/query_parse/variable_position_cache_tests.rs input_names_are_lazy_and_reused_within_one_positions_instance, input_names_are_not_shared_between_schema_views",
    },
];
