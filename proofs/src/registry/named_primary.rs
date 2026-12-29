use super::{Axis::*, Property, Tier::*};

/// The SDL parser checks each relation, not just each pair of types.
pub(super) const CRATES: &str = "query";

pub(super) const PROPERTIES: &[Property] = &[
    Property {
        family: "Named primary",
        name: "INV_PerName: a valid link between two types cannot hide another link's missing or duplicate primary",
        axis: Tla,
        anchor: "crates/engine/query/src/sdl_parse/validation.rs SdlParser::validate_types",
        model_ref: "MC_NamedPrimary_{Green,Red_Skip}.cfg",
        tiers: &[Boundary],
        bound_by: "tools/integration-test/tests/testo/collection_version/one_one.rs each_relation_needs_its_own_primary, two_relations_can_choose_opposite_primaries",
    },
    Property {
        family: "Named primary",
        name: "symmetric / each_pair / order_independent / invalid_after_prefix: checking one direction of every pair gives the same answer in either field order",
        axis: Lean,
        anchor: "crates/engine/query/src/sdl_parse/validation.rs SdlParser::validate_types",
        model_ref: "NamedPrimary (lake build)",
        tiers: &[Boundary],
        bound_by: "tools/integration-test/tests/testo/collection_version/one_one.rs each_relation_needs_its_own_primary, two_relations_can_choose_opposite_primaries",
    },
];
