use super::{Axis, Property, Tier};

pub(super) const CRATES: &str = "defra-http, integration-test";
const PLAN: &str = "crates/surfaces/http/src/handlers/collections.rs delete_collections_by_names";
const CASE: &str = "tools/integration-test/tests/testo/collection/delete_selectors.rs later_selectors_cannot_change_the_collection_or_scope; crates/surfaces/http/src/handlers/collections_tests.rs delete_collections_uses_each_first_query_value, invalid_delete_selectors_never_reach_collection_management";

pub(super) const PROPERTIES: &[Property] = &[
    Property {
        family: "The first collection deletion query value determines each selector",
        name: "The first collection deletion query value determines each selector",
        axis: Axis::Lean,
        anchor: PLAN,
        model_ref: "CollectionDeleteSelector.found / unrelated / stable",
        tiers: &[Tier::Contract],
        bound_by: CASE,
    },
    Property {
        family: "The first collection deletion query value determines each selector",
        name: "INV_First",
        axis: Axis::Tla,
        anchor: PLAN,
        model_ref: "MC_CollectionDeleteSelector_{Green,Red_Name,Red_Scope,Red_Bad,Red_Csv,Red_Default,Red_Missing}.cfg",
        tiers: &[Tier::Contract],
        bound_by: CASE,
    },
];
