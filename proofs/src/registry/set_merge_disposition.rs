use super::{Axis::*, Property, Tier::*};

/// The crates this family's models cover.
pub(super) const CRATES: &str = "crdt, db-merge, db";

pub(super) const PROPERTIES: &[Property] = &[
    Property {
        // A set block is judged by the declaration of the version that wrote
        // it when this node holds that version, active or not, and by the
        // active declaration otherwise. It lands only on an active field
        // that matches; a renamed, removed or redeclared one retries, after
        // the block itself was checked. An applied block never moves a
        // document off the active version.
        family: "Set CRDT merge disposition",
        name: "INV_NoFalseTerminal / INV_HeldConflictsTerminal / INV_UnheldConflictsRetry / INV_MissingRetries / INV_StoredStateRetries / INV_ApplyOnlyCompatible / INV_CompatibleApplies / INV_IntrinsicTerminal / INV_CompatibleStoredStays / INV_IncompatibleUsesActive / INV_ActiveStays / INV_LandsOnHeldVersion: a set block that conflicts with its own held declaration is refused for good whatever the active version declares, a conflict with the active fallback or with stored state retries, a judging version without the field retries, a block applies only on a matching active field, invalid operations are terminal once the declaration matches, and an applied block leaves a document on the active version there and any other on a version this node holds",
        axis: Tla,
        anchor: "crates/database/db/src/merge/merge_handler/field.rs merge_field_delta_in_txn; crates/database/db/src/merge/merge_handler/field_tagged.rs merge_field_tagged, tagged_effect_error; crates/database/db/src/merge/merge_handler/composite_persist.rs persist_merged_document; crates/database/db/src/merge/merge_handler/chunk_identity.rs exact_collection_version; crates/database/db/src/merge/merge_handler/error.rs MergeError::disposition; crates/building-blocks/crdt/src/field/registry.rs Crdts::delta; crates/building-blocks/crdt/src/field/mod.rs native_delta; crates/building-blocks/crdt/src/field/set.rs operand_from_op",
        model_ref: "MC_SetMergeDisposition_{Green,Red_ActiveVersion,Red_BlockVersion,Red_CompatibleStored,Red_IncompatibleStored,Red_BorrowActive,Red_FalseTerminal,Red_FamilyUnheld,Red_LandAnywhere,Red_LandingFirst,Red_RetryCompatible,Red_RetryIntrinsic,Red_StateTerminal,Red_UnheldLanding}.cfg",
        tiers: &[Contract],
        bound_by: "crates/database/db/tests/merge/merge_handler_tests.rs a_set_block_is_judged_by_its_own_version_and_lands_in_the_active_one, an_older_composite_with_a_set_and_an_lww_write_keeps_the_newer_fields, a_set_remove_survives_a_change_of_part_ids_and_an_older_add, a_set_block_preserves_a_compatible_stored_layout_and_uses_active_for_an_absent_field, a_set_write_keeps_a_sibling_added_by_the_newer_version, a_set_block_lands_on_a_document_stored_under_an_older_version, a_text_block_naming_an_older_version_does_not_land_on_an_lww_field, invalid_peer_set_operation_is_terminal_while_state_mismatch_is_retryable, a_set_operation_from_an_unloaded_schema_version_stays_retryable, a_wrong_kind_set_operation_for_a_held_inactive_version_is_terminal, a_set_operation_from_an_unheld_version_with_another_family_stays_retryable, a_counter_block_on_an_lww_field_is_refused, a_text_block_on_an_lww_field_is_refused, a_set_block_on_a_held_active_lww_field_is_terminal, a_set_block_on_a_held_inactive_lww_field_is_terminal",
    },
];
