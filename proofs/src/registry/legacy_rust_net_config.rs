use super::{Axis::*, Property, Tier::*};

pub(super) const CRATES: &str = "cli";

pub(super) const PROPERTIES: &[Property] = &[
    Property {
        family: "Legacy Rust network config",
        name: "INV_Compatibility: normalize before strict parsing and preserve migrated restrictions",
        axis: Tla,
        anchor: "crates/entry-points/cli/src/config/mod.rs Config::load_from_file; crates/entry-points/cli/src/config/removed_keys.rs apply; crates/entry-points/cli/src/config/sections.rs NetConfig",
        model_ref: "MC_LegacyRustNetConfig_{Green,Red_AcceptUnknown,Red_DropRestriction,Red_DropMigration,Red_ParseFirst,Red_Skip}.cfg",
        tiers: &[Contract],
        bound_by: "tools/integration-test/tests/testo/node/legacy_rust_config.rs a_legacy_rust_config_starts_on_pinc; tools/integration-test/tests/testo/node/go_config.rs an_unknown_net_key_fails_the_load, a_legacy_allowlist_restricts_inbound_peers",
    },
    Property {
        family: "Legacy Rust network config",
        name: "retired_discarded / migrated_removed / other_keys_kept / allowlist_removed / binds_removed: remove ignored and migrated legacy keys after successful normalization",
        axis: Lean,
        anchor: "crates/entry-points/cli/src/config/removed_keys.rs apply, REMOVED_NET_KEYS",
        model_ref: "LegacyRustNetConfig (lake build)",
        tiers: &[Contract],
        bound_by: "crates/entry-points/cli/src/config/removed_keys.rs the_table_matches_the_lean_model, the_models_migrated_keys_leave_the_strict_parser",
    },
];
