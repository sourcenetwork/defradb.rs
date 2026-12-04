use super::{Axis::*, Property, Tier::*};

pub(super) const CRATES: &str = "cli";

pub(super) const PROPERTIES: &[Property] = &[
    Property {
        family: "Legacy network config",
        name: "InvalidRefused / ConflictRefused / RestrictionPreserved / EmptyLegacyPreservesCurrent: startup refuses invalid or conflicting legacy settings, preserves valid restrictions and binds, and keeps the current setting when legacy is empty",
        axis: Tla,
        anchor: "crates/entry-points/cli/src/config/removed_keys.rs migrate_allowlist; crates/entry-points/cli/src/config/removed_keys.rs migrate_bind",
        model_ref: "MC_LegacyNetConfig_{Green,Red_Conflict,Red_Drop,Red_Empty,Red_Invalid}.cfg",
        tiers: &[Contract],
        bound_by: "tools/integration-test/tests/testo/node/go_config.rs a_legacy_allowlist_must_be_migratable; tools/integration-test/tests/testo/node/go_config.rs a_legacy_allowlist_restricts_inbound_peers; tools/integration-test/tests/testo/node/go_config.rs an_empty_legacy_allowlist_preserves_the_current_restriction; tools/integration-test/tests/testo/node/go_config.rs legacy_bind_settings_migrate; tools/integration-test/tests/testo/node/go_config.rs conflicting_legacy_bind_settings_fail_the_load",
    },
    Property {
        family: "Legacy network config",
        name: "normalized_migration / equivalent_lists_migrate / empty_migration / bind_preserved / unset_bind: equivalent peer lists compare as sorted sets while successful loads preserve restrictions and binds",
        axis: Lean,
        anchor: "crates/entry-points/cli/src/config/removed_keys.rs migrate_allowlist; crates/entry-points/cli/src/config/removed_keys.rs migrate_bind",
        model_ref: "LegacyNetConfig (lake build)",
        tiers: &[Contract],
        bound_by: "crates/entry-points/cli/src/config/removed_keys.rs a_legacy_allowlist_survives_config_load; crates/entry-points/cli/src/config/removed_keys.rs legacy_bind_values_keep_their_typed_meaning",
    },
];
