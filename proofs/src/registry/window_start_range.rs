use super::{Axis, Property, Tier};

pub(super) const CRATES: &str = "db, integration-test";
const ANCHOR: &str = "crates/database/db/src/downsample/parse.rs bucket_start_nanos; crates/database/db/src/downsample/validate.rs DB::validate_downsample_write; crates/database/db/src/downsample/aggregate.rs DB::aggregate_samples_into_windows";
const CASES: &str = "tools/integration-test/tests/testo/downsample_windows.rs an_unrepresentable_window_start_refuses_the_source_write, an_unrepresentable_window_start_refuses_backfill, pre_epoch_samples_use_the_preceding_second";

pub(super) const PROPERTIES: &[Property] = &[
    Property {
        family: "Downsample window start range",
        name: "contains / refuses: checked flooring keeps the timestamp in its interval or reports underflow",
        axis: Axis::Lean,
        anchor: ANCHOR,
        model_ref: "WindowStartRange.contains / WindowStartRange.refuses",
        tiers: &[Tier::Contract],
        bound_by: CASES,
    },
    Property {
        family: "Downsample window start range",
        name: "INV_Start",
        axis: Axis::Tla,
        anchor: ANCHOR,
        model_ref: "MC_WindowStartRange_{Green,Red_Write,Red_Backfill,Red_Truncate,Red_Endpoint}.cfg",
        tiers: &[Tier::Contract],
        bound_by: CASES,
    },
];
