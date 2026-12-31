use super::{Axis::*, Property, Tier::*};

pub(super) const CRATES: &str = "cli, http";

pub(super) const PROPERTIES: &[Property] = &[
    Property {
        family: "Index create output",
        name: "INV_Directions / INV_Identity / INV_KindFields / INV_Listing / INV_TopFields",
        axis: Tla,
        anchor: "crates/entry-points/cli/src/commands/client/index.rs IndexNewArgs::execute; crates/entry-points/cli/src/commands/client/index_fields.rs parse; crates/entry-points/cli/src/commands/client/http_client/index.rs HttpClient::index_create_description_with_build_mode; crates/surfaces/http/src/handlers/index/go_description.rs GoIndexDescription::serialize, serialize_listed_description; crates/surfaces/http/src/handlers/index/go_api.rs go_create_index; crates/surfaces/http/src/index_adapter.rs IndexAdapter::create_index",
        model_ref: "MC_IndexCreateOutput_{Green,Red_Id,Red_Kind,Red_Fields,Red_Direction,Red_Listing,Red_TopFields}.cfg",
        tiers: &[Behavioral],
        bound_by: "tools/integration-test/tests/testo/index/new_output.rs client_index_new_prints_the_public_json_shape, client_index_new_preserves_descending_fields, client_index_new_accepts_explicit_case_insensitive_directions, client_index_new_preserves_vector_configuration, malformed_index_field_directions_are_refused, http_index_listings_omit_kind_description_fields, http_txn_index_listing_for_permitted_member_omits_kind_description_fields; tools/integration-test/tests/testo/index/vector_deferred.rs vector_index_create_with_deferred_maintenance_in_sdl_is_stored, vector_index_create_without_maintenance_defaults_to_sync, vector_index_create_with_explicit_sync_maintenance_is_stored_as_default, vector_index_create_with_deferred_maintenance_through_the_index_api; crates/surfaces/http/tests/integration/vector_index_api.rs an_ordered_response_keeps_the_go_wire_shape, the_response_reports_the_kind; crates/surfaces/http/tests/index_listing_shape.rs listings_keep_the_embedded_description_shape_for_every_kind",
    },
    Property {
        family: "Index create output",
        name: "IndexCreateOutput.ordered_fields / vector_fields / print_unchanged / desc_preserved / invalid_refused / persisted_fields / listing_fields",
        axis: Lean,
        anchor: "crates/surfaces/http/src/handlers/index/go_description.rs GoIndexDescription::serialize, serialize_listed_description; crates/entry-points/cli/src/commands/client/index_fields.rs parse; crates/entry-points/cli/src/commands/client/index.rs IndexNewArgs::execute; crates/surfaces/http/src/handlers/index/go_api.rs go_create_index; crates/surfaces/http/src/index_adapter.rs IndexAdapter::create_index",
        model_ref: "IndexCreateOutput (lake build)",
        tiers: &[Boundary],
        bound_by: "crates/entry-points/cli/tests/client/index_fields.rs field_directions_match_go_cli_syntax, malformed_fields_are_not_silently_defaulted; crates/surfaces/http/tests/integration/vector_index_api.rs an_ordered_response_keeps_the_go_wire_shape, the_response_reports_the_kind; crates/surfaces/http/tests/index_listing_shape.rs listings_keep_the_embedded_description_shape_for_every_kind",
    },
];
