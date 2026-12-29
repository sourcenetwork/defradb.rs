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
        bound_by: "proofs/tests/behavioral/unique_isolation.rs one_to_one_composite_keeps_the_standalone_key",
    },
    Property {
        family: "SDL relation index keys",
        name: "aliases / no_local_key / next_component / explicit_position / implicit_position / leading / composite / non_unique / later",
        axis: Lean,
        anchor: "crates/engine/query/src/sdl_parse/builder.rs SdlParser::build_collection",
        model_ref: "SdlRelationIndex (lake build)",
        tiers: &[Boundary],
        bound_by: "crates/engine/query/src/sdl_parse/known_collection_tests.rs an_indexed_relation_to_a_known_collection_indexes_its_id_field",
    },
];
