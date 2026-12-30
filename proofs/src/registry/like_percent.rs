use super::{Axis, Property, Tier};

pub(super) const CRATES: &str = "storage";
const ANCHOR: &str =
    "crates/engine/storage/src/index/matcher/mod.rs like_match / LikeMatcher / NlikeMatcher";
const CASES: &str = "crates/engine/storage/src/index/matcher/tests.rs an_internal_percent_can_consume_no_characters";

pub(super) const PROPERTIES: &[Property] = &[
    Property {
        family: "Storage LIKE percent recurrence",
        name: "empty / extend / exact",
        axis: Axis::Lean,
        anchor: ANCHOR,
        model_ref: "LikePercent.empty / LikePercent.extend / LikePercent.exact",
        tiers: &[Tier::Contract],
        bound_by: CASES,
    },
    Property {
        family: "Storage LIKE percent recurrence",
        name: "INV_Like",
        axis: Axis::Tla,
        anchor: ANCHOR,
        model_ref: "MC_LikePercent_{Green,Red_Diagonal,Red_Extend,Red_Nonstring}.cfg",
        tiers: &[Tier::Contract],
        bound_by: CASES,
    },
];
