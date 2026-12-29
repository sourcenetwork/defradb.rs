use super::{Axis::*, Property, Tier::*};

pub(super) const CRATES: &str = "query";

pub(super) const PROPERTIES: &[Property] = &[
    Property {
        family: "SDL relation index keys",
        name: "INV_Progress / INV_Terms / INV_Unknown / INV_Name / INV_Cover",
        axis: Tla,
        anchor: "crates/engine/query/src/sdl_parse/builder.rs SdlParser::build_collection; crates/engine/query/src/sdl_parse/helpers.rs generate_index_name",
        model_ref: "MC_SdlRelationIndex_{Green,Red_*}.cfg",
        tiers: &[Behavioral],
        bound_by: "tools/integration-test/tests/testo/index/sdl_relation.rs relation_id_lookups_match_a_scan_across_restart, self_and_named_relations_list_their_local_keys, includes_keep_order_directions_and_explicit_keys, only_local_keys_cover_one_to_one_indexes, a_non_unique_leading_relation_is_refused, a_later_field_can_be_absent_from_the_document, unknown_included_fields_are_refused",
    },
    Property {
        family: "SDL relation index keys",
        name: "aliases / no_local_key / next_component / explicit_position / implicit_position / leading / later",
        axis: Lean,
        anchor: "crates/engine/query/src/sdl_parse/builder.rs SdlParser::build_collection",
        model_ref: "SdlRelationIndex (lake build)",
        tiers: &[Boundary],
        bound_by: "crates/engine/query/src/sdl_parse/known_collection_tests.rs an_indexed_relation_to_a_known_collection_indexes_its_id_field",
    },
];
