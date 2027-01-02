use super::{Axis, Property, Tier};

pub(super) const CRATES: &str = "cli";
const ANCHOR: &str = "crates/entry-points/cli/src/logging/filter.rs apply_overrides";
const CASES: &str = "crates/entry-points/cli/tests/integration/log_overrides.rs target_overrides_filter_emitted_events, invalid_directives_stop_the_command";

pub(super) const PROPERTIES: &[Property] = &[
    Property {
        family: "LoggerOverrides",
        name: "named / specific / other",
        axis: Axis::Lean,
        anchor: ANCHOR,
        model_ref: "LoggerOverrides.named / LoggerOverrides.specific / LoggerOverrides.other",
        tiers: &[Tier::Contract],
        bound_by: CASES,
    },
    Property {
        family: "LoggerOverrides",
        name: "INV_Levels",
        axis: Axis::Tla,
        anchor: ANCHOR,
        model_ref: "MC_LoggerOverrides_{Green,Red_Key,Red_Level,Red_Missing,Red_Child,Red_Empty,Red_Leak,Red_Ignore}.cfg",
        tiers: &[Tier::Contract],
        bound_by: CASES,
    },
];
