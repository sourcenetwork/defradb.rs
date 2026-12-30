use super::{Axis, Property, Tier};

pub(super) const CRATES: &str = "schema";
const ANCHOR: &str =
    "crates/foundation/schema/src/relation.rs finalize_relations / finalize_relations_hashmap";
const CASES: &str = "crates/foundation/schema/tests/integration/relation_id_fields_tests.rs test_finalize_relations_retains_collections_for_retry / test_finalize_relations_hashmap_retains_collections_for_retry";

pub(super) const PROPERTIES: &[Property] = &[
    Property {
        family: "Collection ownership on relation errors",
        name: "retained / retry",
        axis: Axis::Lean,
        anchor: ANCHOR,
        model_ref: "RelationOwners.retained / RelationOwners.retry",
        tiers: &[Tier::Contract],
        bound_by: CASES,
    },
    Property {
        family: "Collection ownership on relation errors",
        name: "INV_Owners",
        axis: Axis::Tla,
        anchor: ANCHOR,
        model_ref: "MC_RelationOwners_{Green,Red_Drain,Red_Remove,Red_Ignore}.cfg",
        tiers: &[Tier::Contract],
        bound_by: CASES,
    },
];
