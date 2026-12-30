use super::{Axis::*, Property, Tier::*};

pub(super) const CRATES: &str = "cli";

pub(super) const PROPERTIES: &[Property] = &[
    Property {
        family: "CLI root directory",
        name: "INV_Config / INV_Once / INV_Absolute: commands use the selected config and prefix only relative children, once",
        axis: Tla,
        anchor: "crates/entry-points/cli/src/config/mod.rs Config::load, resolve_rootdir, resolve_paths, data_path, keyring_path; crates/entry-points/cli/src/commands/mod.rs open_keyring; crates/entry-points/cli/src/commands/storage.rs checkpoint",
        model_ref: "MC_CliRootdir_{Green,Red_Unanchored,Red_RebaseRoot,Red_RebaseChild,Red_EnvWins,Red_Lossy}.cfg",
        tiers: &[Behavioral, Contract],
        bound_by: "tools/integration-test/tests/testo/node/rootdir.rs checkpoint_uses_the_selected_root_once, empty_file_keyring_opens_under_the_selected_root, relative_and_absolute_roots_share_paths",
    },
    Property {
        family: "CLI root directory",
        name: "once / same_destination / external_unchanged: an anchored root makes loading and consuming equivalent to one join",
        axis: Lean,
        anchor: "crates/entry-points/cli/src/config/mod.rs Config::resolve_rootdir, resolve_paths, data_path, keyring_path",
        model_ref: "CliRootdir (lake build)",
        tiers: &[Contract],
        bound_by: "tools/integration-test/tests/testo/node/rootdir.rs relative_and_absolute_roots_share_paths",
    },
];
