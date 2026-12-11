use super::{Axis::*, Property, Tier::*};

pub(super) const CRATES: &str = "cli";

pub(super) const PROPERTIES: &[Property] = &[
    Property {
        family: "Legacy network config",
        name: "InvalidRefused / CurrentInvalidRefused / ConflictRefused / RestrictionPreserved / EmptyLegacyPreservesCurrent / FlagReplacesFileSetting / InvalidFlagRefused: startup checks the effective setting once, after the flags, so a flag replaces a setting the file would fail with and a malformed flag fails the start, and otherwise refuses invalid legacy or current settings and conflicts, preserves valid restrictions and binds, and keeps the current setting when legacy is empty",
        axis: Tla,
        anchor: "crates/entry-points/cli/src/config/removed_keys.rs migrate_allowlist; crates/entry-points/cli/src/config/removed_keys.rs migrate_bind",
        model_ref: "MC_LegacyNetConfig_{Green,Red_Conflict,Red_Current,Red_Drop,Red_Early,Red_Empty,Red_Flag,Red_Invalid}.cfg",
        tiers: &[Contract],
        bound_by: "tools/integration-test/tests/testo/node/go_config.rs a_flag_replaces_a_malformed_current_allowlist; tools/integration-test/tests/testo/node/go_config.rs a_flag_replaces_a_malformed_current_bind; tools/integration-test/tests/testo/node/go_config.rs a_malformed_flag_allowlist_fails_the_start; tools/integration-test/tests/testo/node/go_config.rs a_legacy_allowlist_must_be_migratable; tools/integration-test/tests/testo/node/go_config.rs a_malformed_current_allowlist_fails_the_load; tools/integration-test/tests/testo/node/go_config.rs a_legacy_allowlist_restricts_inbound_peers; tools/integration-test/tests/testo/node/go_config.rs an_empty_legacy_allowlist_preserves_the_current_restriction; tools/integration-test/tests/testo/node/go_config.rs legacy_bind_settings_migrate; tools/integration-test/tests/testo/node/go_config.rs legacy_bind_values_preserve_current_settings; tools/integration-test/tests/testo/node/go_config.rs conflicting_legacy_bind_settings_fail_the_load",
    },
    Property {
        family: "Legacy network config",
        name: "normalized_migration / equivalent_lists_migrate / empty_migration / flag_wins / flag_refused / bind_preserved / unset_bind: equivalent peer lists compare as sorted sets, a flag's value is the effective one, and successful loads preserve restrictions and binds",
        axis: Lean,
        anchor: "crates/entry-points/cli/src/config/removed_keys.rs migrate_allowlist; crates/entry-points/cli/src/config/removed_keys.rs migrate_bind",
        model_ref: "LegacyNetConfig (lake build)",
        tiers: &[Contract],
        bound_by: "crates/entry-points/cli/src/config/removed_keys.rs a_legacy_allowlist_survives_config_load; crates/entry-points/cli/src/config/removed_keys.rs malformed_current_allowlists_fail_even_for_an_empty_legacy_list; crates/entry-points/cli/src/config/removed_keys.rs legacy_bind_values_keep_their_typed_meaning",
    },
];
