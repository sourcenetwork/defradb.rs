use super::{Axis::*, Property, Tier::*};

/// The crates this family's models cover.
pub(super) const CRATES: &str = "db";

pub(super) const PROPERTIES: &[Property] = &[
    Property {
        family: "Collection schema-version OCC",
        name: "INV_NoStaleSchemaWrite — a writer cannot commit against an obsolete structural version",
        axis: Tla,
        anchor: "crates/database/db/src/txn/mod.rs validate_collection_for_write; crates/database/db/src/write/autocommit/{create,update,delete}.rs; crates/database/db/src/definition structural updates",
        model_ref: "MC_CollectionVersionOCC_Green.cfg / MC_CollectionVersionOCC_Red_NoValidation.cfg",
        tiers: &[Boundary],
        bound_by: "",
    },
    Property {
        family: "Collection schema-version OCC",
        name: "INV_StableBranchId / INV_RollbackRestoresHead / INV_RecreatedVisible / INV_DeletedBranchHead / INV_DeletedBranchInputs / INV_DeletedOlderBranchHead / INV_DeletedOlderBranchInputs: branches use the latest successful head, deleting a branch refreshes patch inputs, and a recreated collection stays visible",
        axis: Tla,
        anchor: "crates/database/db/src/definition/patch/store.rs store_new_version; crates/database/db/src/definition/patch/mod.rs patch_collection_with_txn; crates/database/db/src/txn/mod.rs DbTxn::set_statement_savepoint, DbTxn::rollback_statement_savepoint; crates/database/db/src/collection/ops/version.rs delete_collection_version_with_txn; crates/database/db/src/txn/registry/schemas.rs add_collection",
        model_ref: "MC_TxnSchemaHeads_{Green,Red_NodeHead,Red_KeepFailedHead,Red_DeferredForbid,Red_RefreshLocal,Red_RefreshCommitted,Red_ReplaceSurvivingHead}.cfg",
        tiers: &[Contract],
        bound_by: "tools/integration-test/tests/testo/collection_version/updates/transaction_branch_ids.rs two_patches_from_the_same_version_keep_their_ids, a_collection_recreated_in_the_same_transaction_stays_visible, deleting_an_inactive_branch_restores_patch_inputs; tools/integration-test/tests/testo/collection_version/updates/replacement_patch.rs replacing_the_last_versions_keeps_the_collection_and_view_usable",
    },
    Property {
        family: "Collection schema-version OCC",
        name: "staged_matches_committed / other_collection_unchanged / rollback_restores_inputs / recreation_clears_forbid / deletion_inputs: staged heads are isolated, deletion restores surviving inputs, and recreation clears the deletion mark",
        axis: Lean,
        anchor: "crates/database/db/src/txn/mod.rs DbTxn::stage_schema_head, DbTxn::rollback_statement_savepoint; crates/database/db/src/definition/patch/store.rs store_new_version; crates/database/db/src/collection/ops/version.rs delete_collection_version_with_txn",
        model_ref: "TxnSchemaHeads.lean",
        tiers: &[Boundary],
        bound_by: "",
    },
];
