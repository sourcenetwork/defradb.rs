use super::{Axis, Property, Tier};

pub(super) const CRATES: &str = "query, integration-test";
const PLAN: &str = "crates/engine/query/src/planner/builder/filter_prep.rs Planner::prepare_filter";
const CASE: &str = "tools/integration-test/tests/testo/query/one_to_one/with_filter_nested_secondary_relation_id.rs nested_document_id_uses_the_side_that_stores_the_link";

pub(super) const PROPERTIES: &[Property] = &[
    Property {
        family: "Push down only a locally stored relation ID",
        name: "Push down only a locally stored relation ID",
        axis: Axis::Lean,
        anchor: PLAN,
        model_ref: "InverseIdFilter.inverse / primary / orphan",
        tiers: &[Tier::Contract],
        bound_by: CASE,
    },
    Property {
        family: "Push down only a locally stored relation ID",
        name: "INV_Match",
        axis: Axis::Tla,
        anchor: PLAN,
        model_ref: "MC_InverseIdFilter_{Green,Red_Never,Red_Slot,Red_Missing,Red_Compound,Red_Hidden,Red_Orphan,Red_Name}.cfg",
        tiers: &[Tier::Contract],
        bound_by: CASE,
    },
];
