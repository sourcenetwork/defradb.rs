use super::{Axis, Property, Tier};

pub(super) const CRATES: &str = "cli";
const ANCHOR: &str =
    "crates/entry-points/cli/src/config/mod.rs Config::load / create_if_missing / load_from_file";
const CASES: &str = "tools/integration-test/tests/testo/node/rootdir.rs version_reports_config_read_error_when_root_is_a_file / a_config_link_loop_is_not_a_missing_file / relative_and_absolute_roots_share_paths";

pub(super) const PROPERTIES: &[Property] = &[
    Property {
        family: "Configuration file lookup",
        name: "onlyAbsent / existing / retains",
        axis: Axis::Lean,
        anchor: ANCHOR,
        model_ref: "ConfigLookup.onlyAbsent / ConfigLookup.existing / ConfigLookup.retains",
        tiers: &[Tier::Contract],
        bound_by: CASES,
    },
    Property {
        family: "Configuration file lookup",
        name: "INV_Lookup",
        axis: Axis::Tla,
        anchor: ANCHOR,
        model_ref: "MC_ConfigLookup_{Green,Red_Skip,Red_Cause,Red_Missing,Red_Overwrite}.cfg",
        tiers: &[Tier::Contract],
        bound_by: CASES,
    },
];
