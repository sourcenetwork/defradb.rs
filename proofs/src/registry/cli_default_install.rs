use super::{Axis, Property, Tier};

pub(super) const CRATES: &str = "cli";
const ANCHOR: &str =
    "crates/entry-points/cli/src/config/mod.rs Config::create_if_missing, install_defaults";
const CASES: &str = "crates/entry-points/cli/tests/unit/default_config.rs a_config_installed_during_staging_wins, failed_staging_leaves_no_partial_config, a_new_config_is_complete_and_existing_settings_are_kept";

pub(super) const PROPERTIES: &[Property] = &[
    Property {
        family: "CliDefaultInstall",
        name: "competing / failure / complete",
        axis: Axis::Lean,
        anchor: ANCHOR,
        model_ref: "CliDefaultInstall.competing / CliDefaultInstall.failure / CliDefaultInstall.complete",
        tiers: &[Tier::Contract],
        bound_by: CASES,
    },
    Property {
        family: "CliDefaultInstall",
        name: "INV_Install",
        axis: Axis::Tla,
        anchor: ANCHOR,
        model_ref: "MC_CliDefaultInstall_{Green,Red_Partial,Red_Overwrite,Red_Skip,Red_Leak,Red_Silent}.cfg",
        tiers: &[Tier::Contract],
        bound_by: CASES,
    },
];
