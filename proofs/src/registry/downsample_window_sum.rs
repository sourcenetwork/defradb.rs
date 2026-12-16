use super::{Axis::*, Property, Tier::*};

/// The crates this family's models cover.
pub(super) const CRATES: &str = "db";

const ANCHOR: &str = "crates/database/db/src/downsample/aggregate.rs DB::aggregate_samples_into_windows; crates/database/db/src/downsample/types.rs WindowSum::add, WindowSum::to_value; crates/database/db/src/downsample/parse.rs numeric_value_to_normal_value";
const TESTO: &str = "tools/integration-test/tests/testo/downsample_windows.rs integer_window_sum_is_exact_after_an_out_of_range_prefix, wide_integer_window_sum_is_stored_only_by_a_float_target";

pub(super) const PROPERTIES: &[Property] = &[
    Property {
        family: "Downsample window sum",
        name: "ExactPrefix / NoEarlyRefusal / FinalDisposition: integer samples accumulate exactly without early refusal, and only the completed total is converted for the destination",
        axis: Tla,
        anchor: ANCHOR,
        model_ref: "MC_DownsampleWindowSum_{Green,Red_WrapPrefix,Red_RefuseWidePrefix,Red_AcceptWideInt,Red_RejectWideFloat}.cfg",
        tiers: &[Behavioral],
        bound_by: TESTO,
    },
    Property {
        family: "Downsample window sum",
        name: "prefix_fits_wide / int_disposition / float_disposition: bounded integer prefixes fit the wide accumulator, Int preserves in-range totals, and Float casts the exact total",
        axis: Lean,
        anchor: ANCHOR,
        model_ref: "DownsampleWindowSum.prefix_fits_wide / DownsampleWindowSum.int_disposition / DownsampleWindowSum.float_disposition (lake build DownsampleWindowSum)",
        tiers: &[Behavioral],
        bound_by: TESTO,
    },
];
