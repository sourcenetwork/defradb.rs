use super::{Axis, Property, Tier};

pub(super) const CRATES: &str = "cli";
const ANCHOR: &str = "crates/entry-points/cli/src/commands/sdl.rs write_output, write_output_with; crates/entry-points/cli/src/commands/wizard/replace_file.rs replace_output, keep_permissions";
const CASES: &str = "crates/entry-points/cli/tests/unit/sdl_publish.rs failed_replacement_keeps_the_complete_schema, successful_replacement_publishes_only_complete_output, overwrite_of_a_missing_schema_uses_normal_file_permissions, authorized_replacement_keeps_symlinks_and_permissions";

pub(super) const PROPERTIES: &[Property] = &[
    Property {
        family: "CliSdlReplacement",
        name: "failed_write / failed_publish / complete / fresh / existing",
        axis: Axis::Lean,
        anchor: ANCHOR,
        model_ref: "CliSdlReplacement.failed_write / CliSdlReplacement.failed_publish / CliSdlReplacement.complete / CliSdlReplacement.fresh / CliSdlReplacement.existing",
        tiers: &[Tier::Contract],
        bound_by: CASES,
    },
    Property {
        family: "CliSdlReplacement",
        name: "INV_Visible",
        axis: Axis::Tla,
        anchor: ANCHOR,
        model_ref: "MC_CliSdlReplacement_{Green,Red_Truncate,Red_Early,Red_Unlink,Red_Leak,Red_Private,Red_Forget}.cfg",
        tiers: &[Tier::Contract],
        bound_by: CASES,
    },
];
