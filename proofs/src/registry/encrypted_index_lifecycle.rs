use super::{Axis::*, Property, Tier::*};

pub(super) const CRATES: &str = "db, storage";

pub(super) const PROPERTIES: &[Property] = &[
    Property {
        family: "Encrypted index lifecycle",
        name: "INV_Rollback / INV_Dropped / INV_Fresh / INV_Others",
        axis: Tla,
        anchor: "crates/database/db/src/collection/encrypted_index.rs DB::delete_encrypted_index_in, DB::add_encrypted_index_in, DB::rewrite_definition_in; crates/database/db/src/collection/ops/mod.rs delete_prefix",
        model_ref: "MC_EncryptedIndexLifecycle_{Green,Red_*}.cfg",
        tiers: &[Behavioral],
        bound_by: "tools/integration-test/tests/testo/searchable_encryption/lifecycle.rs recreating_an_encrypted_index_forgets_old_matches",
    },
    Property {
        family: "Encrypted index lifecycle",
        name: "EncryptedIndexLifecycle.cleared / preserved / fresh",
        axis: Lean,
        anchor: "crates/engine/storage/src/keys/datastore/misc.rs DatastoreSE::index_prefix; crates/database/db/src/collection/encrypted_index.rs DB::rewrite_definition_in; crates/database/db/src/collection/ops/mod.rs delete_prefix",
        model_ref: "EncryptedIndexLifecycle (lake build)",
        tiers: &[Contract],
        bound_by: "crates/database/db/tests/collection/encrypted_index_client.rs encrypted_index_sweeps_only_its_own_records_in_the_callers_transaction",
    },
];
