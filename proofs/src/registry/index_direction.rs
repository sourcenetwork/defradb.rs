use super::{Axis::*, Property, Tier::*};

pub(super) const CRATES: &str = "db, defra-http, cli";

pub(super) const PROPERTIES: &[Property] = &[
    Property {
        family: "Index direction and refusal order",
        name: "INV_Authorization / INV_Direction / INV_NoResidue / INV_Shape",
        axis: Tla,
        anchor: "crates/surfaces/http/src/handlers/index/go_api.rs go_create_index; crates/database/db/src/index/client.rs DB::create_index_as; crates/database/db/src/index/manager/mod.rs IndexManager::requested_kind; crates/entry-points/cli/src/commands/client/index.rs IndexNewArgs::indexed_fields",
        model_ref: "MC_IndexDirection_{Green,Red_Auth,Red_Direction,Red_Residue,Red_Shape}.cfg",
        tiers: &[Behavioral],
        bound_by: "tools/integration-test/tests/testo/index/vector_direction.rs a_descending_vector_index_is_refused_without_creating_one, a_descending_vector_index_is_refused_inside_a_transaction, ascending_vectors_and_descending_ordered_indexes_remain_valid, autocommit_authorization_precedes_index_kind_refusals, cli_extra_colons_are_malformed_before_order_validation",
    },
    Property {
        family: "Index direction and refusal order",
        name: "get_first / create_first / descending_vector / positives / no_residue / shape_first",
        axis: Lean,
        anchor: "crates/database/db/src/index/manager/mod.rs IndexManager::requested_kind; crates/database/db/src/index/client.rs DB::create_index_as; crates/entry-points/cli/src/commands/client/index.rs IndexNewArgs::indexed_fields",
        model_ref: "IndexDirection (lake build)",
        tiers: &[Boundary],
        bound_by: "",
    },
];
