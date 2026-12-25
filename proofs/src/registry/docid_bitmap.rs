use super::{Axis::*, Property, Tier::*};

/// The crates this family's models cover.
pub(super) const CRATES: &str = "db, query, storage";

pub(super) const PROPERTIES: &[Property] = &[
    Property {
        family: "DocID bitmap",
        name: "INV_Semantics / INV_Count: ordered patches use final affected-version values and invalidate a moved source",
        axis: Tla,
        anchor: "crates/database/db/src/definition/patch/docid_bitmap.rs track, apply_docid_bitmap_to_every_version",
        model_ref: "MC_DocIDBitmapPatch_{Green,Red_MoveSource,Red_FinalValues,Red_UnusedValue,Red_FinalConflict}.cfg",
        tiers: &[Behavioral],
        bound_by: "crates/database/db/tests/docid/bitmap_patch.rs moving_the_flag_elsewhere_invalidates_its_source_bitmap, ordered_writes_to_one_version_use_the_last_value, a_whole_version_restoration_wins_over_an_earlier_leaf_write, copy_uses_the_engine_value_not_an_unused_member, move_uses_the_engine_value_not_an_unused_member, only_different_final_values_on_distinct_versions_conflict; tools/integration-test/tests/testo/query/docid_bitmap_patch.rs moving_the_flag_to_another_member_invalidates_the_bitmap, ordered_flag_writes_and_whole_version_restoration_keep_the_final_value, copy_and_move_ignore_unused_value_members",
    },
    Property {
        family: "DocID bitmap",
        name: "last_write_wins / whole_version_restores / unused_value_is_ignored / matching_final_values_agree / moved_source_invalidates",
        axis: Lean,
        anchor: "crates/database/db/src/definition/patch/docid_bitmap.rs track, apply_docid_bitmap_to_every_version",
        model_ref: "DocIDBitmapPatch (lake build)",
        tiers: &[Behavioral],
        bound_by: "crates/database/db/tests/docid/bitmap_patch.rs moving_the_flag_elsewhere_invalidates_its_source_bitmap, ordered_writes_to_one_version_use_the_last_value, a_whole_version_restoration_wins_over_an_earlier_leaf_write, copy_uses_the_engine_value_not_an_unused_member, move_uses_the_engine_value_not_an_unused_member, only_different_final_values_on_distinct_versions_conflict",
    },
    Property {
        family: "DocID bitmap",
        name: "INV_RootFlag / INV_Count — reused roots and whole-version patches preserve the count",
        axis: Tla,
        anchor: "crates/database/db/src/collection/ops/create.rs create_collection_with_txn; crates/database/db/src/definition/patch/docid_bitmap.rs apply_docid_bitmap_to_every_version; crates/database/db/src/docid/backfill.rs run, pending_roots, apply_root, seed; crates/database/db/src/docid/bitmap.rs restart_root; crates/database/db/src/merge/merge_handler/definition.rs process_collection_definition_delta_merge",
        model_ref: "MC_DocIDBitmapLifecycle_{Green,Red_EmptyReusedRoot,Red_WholeVersionFlag,Red_WholeVersionMarker,Red_PlainReaddMarker,Red_ReaddFlag,Red_SyncedFlag}.cfg",
        tiers: &[Contract],
        bound_by: "crates/database/db/tests/docid/bitmap_lifecycle.rs replacing_a_version_disables_the_roots_bitmap; tools/integration-test/tests/testo/query/docid_bitmap.rs deleting_a_collection_drops_its_bitmap; tools/integration-test/tests/testo/query/docid_bitmap_lifecycle.rs whole_version_disable_then_enable_never_reuses_a_stale_bitmap, a_collection_added_again_gives_every_version_its_flag; crates/database/db/tests/docid/bitmap_lifecycle.rs re_adding_a_collection_restarts_its_root; crates/database/db/tests/merge/synced_docid_bitmap.rs a_flag_cleared_during_a_definition_merge_holds_for_the_synced_version",
    },
    Property {
        family: "DocID bitmap",
        name: "reused_root_scans / reenabled_root_scans_new_rows / root_flags_agree / empty_rebuild_loses_rows / stale_marker_loses_disabled_writes",
        axis: Lean,
        anchor: "crates/database/db/src/docid/bitmap.rs count_in_txn; crates/database/db/src/definition/patch/docid_bitmap.rs apply_docid_bitmap_to_every_version",
        model_ref: "DocIDBitmapLifecycle (lake build)",
        tiers: &[Contract],
        bound_by: "crates/database/db/tests/docid/bitmap_lifecycle.rs replacing_a_version_disables_the_roots_bitmap; tools/integration-test/tests/testo/query/docid_bitmap.rs deleting_a_collection_drops_its_bitmap",
    },
    Property {
        family: "DocID bitmap",
        name: "INV_NoLostMark / INV_CountCorrect — concurrent bitmap marks merge without loss, and an answered count equals the collection's live rows (scanning when no open built the bitmap)",
        axis: Tla,
        anchor: "crates/engine/storage/src/backends/regolith/merge/docid_bitmap.rs full, fold, live_documents, mark_live, mark_deleted, state_from_ids; crates/database/db/src/docid/bitmap.rs enabled, add, remove, remove_many, reset, disable, count_in_txn",
        model_ref: "MC_DocIDBitmap_{Green,Green_Disabled,Red_WholeWrite,Red_CountPresent,Red_TrustsUnbuilt,Red_WritesWhenDisabled}.cfg",
        tiers: &[Boundary],
        bound_by: "",
    },
    Property {
        family: "DocID bitmap",
        name: "DocIDBitmap.mem_live_iff / mem_live_markLive / not_mem_live_markDeleted / live_merge / merge_comm / merge_assoc / merge_idem / merge_keeps_present / merge_keeps_deleted / Codec.varint_roundtrip / Codec.state_roundtrip / Codec.state_canonical — live membership, create/delete marks, merge laws, and the state and operand encodings",
        axis: Lean,
        anchor: "crates/engine/storage/src/backends/regolith/merge/docid_bitmap.rs Bitmap, DocIDBitmapState, live_documents, mark_live, mark_deleted, operand_from_ids, full, fold, put_uvarint, take_uvarint, encode_body, decode_body, encode_state, decode_state, encode_operand, decode_operand",
        model_ref: "DocIDBitmap (lake build)",
        tiers: &[Contract],
        bound_by: "crates/engine/storage/src/backends/regolith/merge/docid_bitmap.rs bitmap_ranges_are_canonical_and_support_set_operations, live_value_is_present_minus_deleted, merge_order_does_not_change_live_documents, docid_bitmap_operands_obey_the_engine_contract; crates/engine/storage/src/backends/regolith/merge/tests/docid_bitmaps.rs bitmap_operands_touch_every_part_and_fold, deleted_bits_win_over_live_bits_in_any_order",
    },
];
