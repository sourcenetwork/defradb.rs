use super::{Axis, Property, Tier};

pub(super) const CRATES: &str = "cli";
const ANCHOR: &str = "crates/entry-points/cli/src/commands/sdl.rs write_output, write_output_with";
const CASES: &str = "crates/entry-points/cli/tests/unit/sdl_publish.rs failed_replacement_keeps_the_complete_schema, successful_replacement_publishes_only_complete_output";

pub(super) const PROPERTIES: &[Property] = &[
    Property {
        family: "CliSdlReplacement",
        name: "failed_write / failed_publish / complete",
        axis: Axis::Lean,
        anchor: ANCHOR,
        model_ref: "CliSdlReplacement.failed_write / CliSdlReplacement.failed_publish / CliSdlReplacement.complete",
        tiers: &[Tier::Contract],
        bound_by: CASES,
    },
    Property {
        family: "CliSdlReplacement",
        name: "INV_Visible",
        axis: Axis::Tla,
        anchor: ANCHOR,
        model_ref: "MC_CliSdlReplacement_{Green,Red_Truncate,Red_Early,Red_Unlink,Red_Leak}.cfg",
        tiers: &[Tier::Contract],
        bound_by: CASES,
    },
];
