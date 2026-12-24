use super::{Axis::*, Property, Tier::*};

/// The crates this family's models cover.
pub(super) const CRATES: &str = "crdt, db-merge, db";

pub(super) const PROPERTIES: &[Property] = &[
    Property {
        // A block's schema version decides which stored declaration is
        // authoritative: active and held-inactive versions use their exact
        // declaration, while an unheld version uses the active fallback and
        // retries on a declaration or CRDT-family conflict. Malformed or
        // invalid blocks are terminal, and stored set state conflicts retry.
        family: "Set CRDT merge disposition",
        name: "INV_NoFalseTerminal / INV_HeldConflictsTerminal / INV_UnheldConflictsRetry / INV_StoredStateRetries / INV_ApplyOnlyCompatible / INV_CompatibleApplies / INV_IntrinsicTerminal: terminal declaration refusals require a held exact version whose declaration differs; unheld declaration and family conflicts and stored-state conflicts retry; compatible blocks apply; intrinsically malformed or invalid blocks are terminal",
        axis: Tla,
        anchor: "crates/database/db/src/merge/merge_handler/field.rs merge_field_delta_in_txn; crates/database/db/src/merge/merge_handler/field_tagged.rs merge_field_tagged; crates/database/db/src/merge/merge_handler/chunk_identity.rs exact_collection_version; crates/database/db/src/merge/merge_handler/field_ops.rs source_collection; crates/database/db/src/merge/merge_handler/error.rs MergeError::disposition; crates/building-blocks/crdt/src/field/registry.rs Crdts::delta; crates/building-blocks/crdt/src/field/mod.rs native_delta",
        model_ref: "MC_SetMergeDisposition_{Green,Red_ActiveVersion,Red_FamilyUnheld,Red_RetryCompatible,Red_RetryIntrinsic}.cfg",
        tiers: &[Contract],
        bound_by: "crates/database/db/tests/merge/merge_handler_tests.rs invalid_peer_set_operation_is_terminal_while_state_mismatch_is_retryable, a_set_operation_from_an_unloaded_schema_version_stays_retryable, a_wrong_kind_set_operation_for_a_held_inactive_version_is_terminal, a_set_operation_from_an_unheld_version_with_another_family_stays_retryable, a_counter_block_on_an_lww_field_is_refused, a_text_block_on_an_lww_field_is_refused, a_set_block_on_a_held_active_lww_field_is_terminal, a_set_block_on_a_held_inactive_lww_field_is_terminal",
    },
];
