use super::{Axis, Property, Tier};

pub(super) const CRATES: &str = "cli";
const ANCHOR: &str =
    "crates/entry-points/cli/src/config/yaml_value/mod.rs yaml_options, parse_yaml_value";
const CASES: &str = "crates/entry-points/cli/tests/integration/retry_config.rs inherited_retry_intervals_are_loaded_before_migration, invalid_merge_reports_the_config_file";

pub(super) const PROPERTIES: &[Property] = &[
    Property {
        family: "CliYamlMerge",
        name: "inherited / direct / invalid",
        axis: Axis::Lean,
        anchor: ANCHOR,
        model_ref: "CliYamlMerge.inherited / CliYamlMerge.direct / CliYamlMerge.invalid",
        tiers: &[Tier::Contract],
        bound_by: CASES,
    },
    Property {
        family: "CliYamlMerge",
        name: "INV_Merge",
        axis: Axis::Tla,
        anchor: ANCHOR,
        model_ref: "MC_CliYamlMerge_{Green,Red_Silent,Red_Order,Red_Ignore}.cfg",
        tiers: &[Tier::Contract],
        bound_by: CASES,
    },
];
