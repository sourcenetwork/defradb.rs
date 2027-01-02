use super::{Axis::*, Property, Tier::*};

/// The window accumulator lives in the database.
pub(super) const CRATES: &str = "db";

const ANCHOR: &str =
    "crates/database/db/src/downsample/aggregate.rs DB::aggregate_samples_into_windows";
const TESTS: &str = "crates/database/db/tests/downsample/window_sum.rs a_rollup_count_at_the_limit_still_weights_the_average, a_rollup_count_outside_int_fails_before_the_average; tools/integration-test/tests/testo/downsample_windows.rs integer_window_sum_is_exact_after_an_out_of_range_prefix";

pub(super) const PROPERTIES: &[Property] = &[
    Property {
        family: "Downsample count",
        name: "INV_Count: each combined count fits exactly or is refused before averaging",
        axis: Tla,
        anchor: ANCHOR,
        model_ref: "MC_DownsampleCount_{Green,Red_High,Red_Low,Red_Edge}.cfg",
        tiers: &[Boundary],
        bound_by: TESTS,
    },
    Property {
        family: "Downsample count",
        name: "exact / refuses / total: a successful count includes every contribution without wrapping",
        axis: Lean,
        anchor: ANCHOR,
        model_ref: "DownsampleCount (lake build)",
        tiers: &[Boundary],
        bound_by: TESTS,
    },
];
