use super::{Axis::*, Property, Tier::*};

/// The crates this family's models cover.
pub(super) const CRATES: &str = "db, lens";

pub(super) const PROPERTIES: &[Property] = &[
    Property {
        family: "Prepared path lens",
        name: "INV_PreparedBytes",
        axis: Tla,
        anchor: "crates/database/db/src/definition/migration/committed_lenses.rs PreparedLens::new, DB::reload_lens_configs; crates/database/db/src/definition/migration/prepared_path.rs recover_path_modules; crates/database/db/src/definition/migration/set.rs DB::set_migration_in_txn_with_store; crates/database/db/src/txn/registry/schemas.rs DbTransactionRegistry::set_migration_in_txn_as; crates/database/db/src/definition/patch/store.rs DB::store_new_version",
        model_ref: "MC_PreparedPathLens_{Green,Red_Path,Red_Recovery}.cfg",
        tiers: &[Behavioral],
        bound_by: "tools/integration-test/tests/testo/collection_version/prepared_path_lens.rs prepared_bytes_survive_replacement_deletion_and_restart, transaction_commits_prepared_bytes_after_path_replacement, migration_transaction_publishes_prepared_bytes, legacy_path_recovers_stored_bytes_without_the_file, legacy_missing_blocks_refuses_mutable_path_fallback; crates/database/db/tests/definition/patch_publication.rs patch_commit_owes_prepared_migration_bytes",
    },
    Property {
        family: "Prepared path lens",
        name: "prepared_bytes / dual_source_unchanged / metadata_preserved / recovery_exact",
        axis: Lean,
        anchor: "crates/database/db/src/definition/migration/committed_lenses.rs PreparedLens::new; crates/database/db/src/definition/migration/prepared_path.rs recover_path_modules; crates/foundation/lens/src/wasm.rs WasmTransformStore::load_module",
        model_ref: "PreparedPathLens (lake build)",
        tiers: &[Contract],
        bound_by: "crates/database/db/src/definition/migration/prepared_path_tests.rs preparation_freezes_path_only_but_preserves_dual_source, legacy_recovery_checks_blocks_and_preserves_the_record",
    },
];
