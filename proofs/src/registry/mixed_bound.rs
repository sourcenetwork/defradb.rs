use super::{Axis, Property, Tier};

pub(super) const CRATES: &str = "storage";
const ANCHOR: &str =
    "crates/engine/storage/src/index/matcher/mod.rs compare_integer_float / GtMatcher / LtMatcher";
const CASES: &str = "crates/engine/storage/src/index/matcher/tests.rs integer_float_bounds_preserve_the_integer_remainder";

pub(super) const PROPERTIES: &[Property] = &[
    Property {
        family: "Mixed index bounds",
        name: "exactOrder / reverseOrder / unordered",
        axis: Axis::Lean,
        anchor: ANCHOR,
        model_ref: "MixedBound.exactOrder / MixedBound.reverseOrder / MixedBound.unordered",
        tiers: &[Tier::Contract],
        bound_by: CASES,
    },
    Property {
        family: "Mixed index bounds",
        name: "INV_Match",
        axis: Axis::Tla,
        anchor: ANCHOR,
        model_ref: "MC_MixedBound_{Green,Red_Round,Red_Flip,Red_Nan}.cfg",
        tiers: &[Tier::Contract],
        bound_by: CASES,
    },
];
