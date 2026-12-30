use super::{Axis::*, Property, Tier::*};

pub(super) const CRATES: &str = "query";

const WITNESS: &str = "tools/integration-test/tests/testo/index/float32_range.rs rounded_endpoints_match_the_unindexed_filter";

pub(super) const PROPERTIES: &[Property] = &[
    Property {
        family: "Float32 range endpoints",
        name: "INV_Rows",
        axis: Tla,
        anchor: "crates/engine/query/src/planner/index_selection/filter_to_scan.rs filter_to_index_scan; crates/engine/query/src/planner/index_selection/path_bounds.rs composite_range",
        model_ref: "Float32Range.tla; MC_Float32Range_{Green,Red_*}.cfg",
        tiers: &[Boundary],
        bound_by: WITNESS,
    },
    Property {
        family: "Float32 range endpoints",
        name: "same_rows / strict_loses",
        axis: Lean,
        anchor: "crates/engine/query/src/planner/index_selection/values.rs range_bound",
        model_ref: "Float32Range (lake build)",
        tiers: &[Boundary],
        bound_by: WITNESS,
    },
];
