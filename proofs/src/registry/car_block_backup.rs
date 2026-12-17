use super::{Axis::*, Property, Tier::*};

/// The crates this family's models cover.
pub(super) const CRATES: &str = "db, blockstore, car (#3293)";

// The CAR codec's models anchor the code #4112 lands, the export's anchor
// `backup/car_export`, which #4113 lands, and the restore's anchor
// `backup/car_import`, which #4114 lands, and the merge a restore replays
// through; so every anchor names functions on disk.
pub(super) const PROPERTIES: &[Property] = &[
    Property {
        family: "CAR block backup",
        name: "INV_ClosedArchive / INV_PrunedRefused / INV_NoFalsePruned / no deadlock: an export read in one snapshot holds every block its documents' heads reach, refuses a document whose history was pruned, refuses none pruned only after it started, and never gets stuck",
        axis: Tla,
        anchor: "crates/database/db/src/backup/car_export/run.rs export, check_documents; crates/database/db/src/backup/car_export/document.rs walk; crates/database/db/src/backup/car_export/docs.rs heads; crates/database/db/src/collection/ops/prune_history.rs prune_doc_in",
        model_ref: "MC_BackupSnapshot_{Green,Red_NoSnapshot,Red_NoPrunedCheck,Red_RefusedNeedsEntry}.cfg",
        tiers: &[Boundary],
        bound_by: "tools/integration-test/tests/testo/backup/car_export.rs an_export_reaching_pruned_history_fails_and_writes_nothing, an_export_holds_a_documents_whole_history",
    },
    Property {
        family: "CAR block backup",
        name: "INV_NoStall / INV_AllMerged / INV_AllApplied / INV_SameHeads: a restore in stream order meets every block's definition, key, signature and linked fields before the block and a chunk delete after its parent's delete, applies every field delta (a missing key stops the restore instead of skipping the field), and ends with the source's head set in any parent order",
        axis: Tla,
        anchor: "crates/database/db/src/backup/car_import/restore.rs Restore::block, Restore::holds, Restore::merge_awaited, Restore::flush, merge, applied; crates/database/db/src/backup/car_import/restore/batch.rs Restore::merge_pending; crates/database/db/src/merge/merge_handler/composite_fields.rs handle_encryption; crates/database/db/src/merge/merge_handler/error.rs MergeError::RestoreKeyMissing; crates/database/db/src/merge/merge_handler/composite.rs process_composite_delta_merge; crates/database/db/src/merge/merge_handler/encryption.rs decrypt_block_data_from; crates/database/db/src/chunk/peer_delete.rs delete_verdict; crates/database/db/src/merge/merge_handler/batch.rs try_batch_merge; crates/database/db/src/block/heads/document.rs publish",
        model_ref: "MC_BackupRestoreOrder_{Green,Green_ChildFirst,Red_DataBeforeDefinition,Red_FieldDefAfterCollection,Red_NewerVersionFirst,Red_DataBeforeKey,Red_DataBeforeKeyGuarded,Red_CompositeBeforeField,Red_SignatureAfterBlock,Red_ChunkDeleteFirst,Red_NoAheadHold}.cfg",
        tiers: &[Boundary],
        bound_by: "tools/integration-test/tests/testo/backup/car_import.rs an_import_pushed_in_small_pieces_lands_every_document, an_import_into_an_empty_node_gives_back_the_same_documents, an_import_reads_an_encrypted_document_back_with_its_key, an_import_whose_keys_are_missing_stops_on_its_first_document; tools/integration-test/tests/testo/chunk/embed_backup.rs importing_an_articles_backup_brings_its_chunk_vectors_without_the_model",
    },
    Property {
        family: "CAR block backup",
        name: "INV_ExactlyOnce / INV_Complete / INV_NoRewalk / INV_ReimportNoOp / INV_LocalKept / INV_StaysLocal / INV_PeerHeals / INV_ImportKeepsBlocks / INV_NoStalePending / INV_DeferredIsPeers / PROP_Finishes: a restore run again after a crash, a refusal or a lost merged mark skips exactly the frames whose blocks are marked merged and whose relationships are reconciled, marks a block merged only once it is applied, applies every delta once, retries lost marks, removes only relationships the chain revoked, keeps every block it stored from the governance sweep through a refusal too, leaves nothing a peer's offer of the source's history does not apply, loses no block it stored to the orphan sweep while it runs, leaves no pending mark on a merged block, finishes once crashes stop, and a second import of a finished backup changes nothing",
        axis: Tla,
        anchor: "crates/database/db/src/backup/car_import/restore.rs Restore::flush, Restore::merge_awaited, Restore::merge_head, Restore::settle, Restore::mark_merged, Restore::created; crates/database/db/src/backup/car_import/restore/batch.rs Restore::end_span, Restore::merge_pending, Restore::merge_run, Restore::heads; crates/database/db/src/backup/car_import/record.rs record, imported, genesis_mark, doc_mark; crates/database/db/src/backup/pending.rs awaits_import, release, release_in, ImportTurns::remember, ImportTurn::take, ImportTurn::end; crates/engine/storage/src/stores/blockstore.rs import_marker_value, marker_imported; crates/database/db/src/merge/merge_handler/dispatch.rs release_from_import; crates/database/db/src/backup/car_import/run.rs import; crates/database/db/src/block/orphan_gc.rs decide_orphans, decide_in; crates/database/db/src/backup/car_import/state.rs store_relationships; crates/database/db/src/merge/governance/sweep.rs sweep_unmerged_governed, sweep_candidate; crates/database/db/src/merge/merge_handler/batch.rs process_block_in_txn; crates/database/db/src/merge/merge_handler/field_ops.rs apply_field_op_once",
        model_ref: "MC_BackupRestoreResume_{Green,Green_OrphanSweep,Red_SkipStored,Red_StoreMerged,Red_NoPendingGuard,Red_DropPendingOnRefusal,Red_GcIgnoresPending,Red_PendingKeyOutlivesMerge,Red_ReleaseWhileImporting,Red_NoReleaseAtEnd,Red_NoRetagHeld,Red_NoTurnGuard,Red_NoMergeGuard,Red_NoMarkRetry,Red_SkipIgnoresRecords,Red_WalkFinishedFrame,Red_InsertOnly,Red_SkipBeforeRemoval,Red_RemoveLocal,Red_PeerRecheckMissing,Red_NoRecheckAfterRefusal,Red_ReimportReconciles}.cfg",
        tiers: &[Boundary],
        bound_by: "tools/integration-test/tests/testo/backup/car_import.rs a_cut_off_import_fails_and_the_whole_file_finishes_it, an_import_into_a_node_with_data_adds_and_a_second_changes_nothing, an_import_from_before_a_purge_restores_the_document_a_later_backup_purged, a_peer_brings_an_update_a_refused_import_held, an_import_run_again_does_not_judge_again_an_update_it_merged; crates/database/db/tests/database/backup_import.rs the_sweep_forwards_no_block_a_refused_import_left_unmerged, the_orphan_sweep_leaves_what_a_running_import_stored, the_orphan_sweep_reclaims_what_a_refused_import_left, a_head_a_refused_import_left_is_the_peers_once_a_peer_sends_it, the_orphan_sweep_leaves_a_block_a_peer_fetched_that_a_running_import_needs, a_peer_merge_left_unmerged_while_an_import_runs_leaves_the_block_the_imports; crates/database/db/src/block/orphan_gc/tests.rs a_decision_an_import_began_under_does_not_commit; crates/database/db/src/backup/pending/tests.rs a_release_an_import_began_under_does_not_commit, the_last_import_to_end_releases_what_peers_deferred, a_full_deferred_list_drops_its_oldest; crates/database/db/tests/database/backup_import.rs a_block_a_peer_deferred_while_an_import_ran_is_the_peers_once_it_ends",
    },
    Property {
        family: "CAR block backup",
        name: "INV_ChainComplete / INV_NoOldResent / INV_ExactIncrement: an incremental backup, deciding old blocks by the CIDs its parent chain's files list, carries every block the chain lacks, late peer blocks of any priority included, and none the chain holds",
        axis: Tla,
        anchor: "crates/database/db/src/block/heads/document.rs publish; crates/database/db/src/block/builder/write.rs write_document_blocks_with_inputs",
        model_ref: "MC_BackupIncremental_{Green,Red_StopAtOldHeads,Red_PriorityCutoff}.cfg",
        tiers: &[Boundary],
        bound_by: "",
    },
    Property {
        family: "CAR block backup",
        name: "decode_encode / decode_not_minimal / decodeSections_encode / decodeCar_encode: a CAR reader gets back every varint, section and the header a writer wrote, in order, and refuses a non-minimal varint as Rust's reader does",
        axis: Lean,
        anchor: "crates/building-blocks/car/src/varint.rs encode_into, decode; crates/building-blocks/car/src/section.rs SectionReader::next_section",
        model_ref: "CarSection (lake build)",
        tiers: &[Boundary],
        bound_by: "",
    },
    Property {
        family: "CAR block backup",
        name: "frames_reads_original / cut_boundaries_singletons / seek_offset_reads_rest: separated frames cut anywhere read back as the original stream, and a reader seeking to the seek table's compressed offset for frame k decodes exactly the rest",
        axis: Lean,
        anchor: "crates/building-blocks/car/src/frames.rs FrameWriter, FrameReader, SeekTable::slice_from",
        model_ref: "BackupFrames (lake build)",
        tiers: &[Boundary],
        bound_by: "",
    },
    Property {
        family: "CAR block backup",
        name: "decodeTable_encode / decoded_offsets / frame_start_in_stream / decodeTable_too_short / decodeTable_wrong_magic / decodeTable_wrong_descriptor / decodeTable_wrong_length: a seek table read back gives every frame's sizes, its offsets name where each frame starts in the compressed and decompressed streams, and a table too short, with another mark, with a nonzero descriptor or with a count that does not fill its bytes is refused",
        axis: Lean,
        anchor: "crates/building-blocks/car/src/frames.rs SeekTable::encode, SeekTable::decode, SeekTable::offsets",
        model_ref: "BackupSeekTable (lake build)",
        tiers: &[Boundary],
        bound_by: "",
    },
    Property {
        family: "CAR block backup",
        name: "classify_not_a_map / classify_without_dbk / encode_classifies_as_written / classify_state_text_kind / classify_state_without_kind / classify_state_kind_not_text / classify_unknown_state_kind_old / classify_unknown_state_kind_new / classify_unknown_old / classify_unknown_new / unknown_old_is_not_a_block / classify_two_dbks / classify_two_kinds_any_dbk / classify_two_state_kinds / first_section_is_the_header / first_section_must_be_the_header / first_section_header_two_kinds_is_refused / first_section_with_two_dbks_is_refused / first_section_state_kind_not_text_is_refused / first_section_state_two_kinds_is_refused / second_header_is_refused: a block's $dbk key names its record kind: a non-map or a map without $dbk is a plain block, a known $dbk is that kind past the first section, a state record only with a text kind this version writes, an unknown one is an error at this minor or older and an unknown event at a newer one, a map with two $dbk keys or a state record with two kind keys is refused, a header is the first section and a later one is refused",
        axis: Lean,
        anchor: "crates/building-blocks/car/src/record/kind.rs read_fields; crates/building-blocks/car/src/record/mod.rs record_kind; crates/building-blocks/car/src/reader.rs push_unknown",
        model_ref: "BackupRecordKind (lake build)",
        tiers: &[Boundary],
        bound_by: "",
    },
    Property {
        family: "CAR block backup",
        name: "crawl_item / item_steps / scan_finds_marker / namesKind_map / scan_without_marker / mapNodes_le / item_cost_le_bytes / check_item / small_record_admitted / written_is_admitted / step_stack_bounded / stack_bounded / too_deep: the walk steps over exactly one value of any depth with no stack for definite nesting and charges each of its items once, a map's scan finds $dbk behind values of any depth (an indefinite key among them) and names no kind without one, a map is charged its B-tree nodes, no value is charged more than 1,680 bytes for each byte it takes, a record is admitted exactly when its charge is within 32 MiB, the writer's check is the reader's, and the walk keeps at most 128 open indefinite levels",
        axis: Lean,
        anchor: "crates/building-blocks/car/src/record/kind.rs crawl, scan_pairs, names_kind; crates/building-blocks/car/src/record/budget.rs cost, check, map_nodes",
        model_ref: "BackupRecordWalk (lake build)",
        tiers: &[Boundary],
        bound_by: "",
    },
    Property {
        family: "CAR block backup",
        name: "names_lt / sort_is_topological / encryption_first: emitting a document's blocks by (priority, kind) puts every block before the blocks that name it",
        axis: Lean,
        anchor: "crates/database/db/src/backup/car_export/document.rs walk, segment, deletes; crates/database/db/src/backup/car_export/run.rs write_documents; crates/database/db/src/block/builder/write.rs write_document_blocks_with_inputs",
        model_ref: "BackupEmissionOrder (lake build)",
        tiers: &[Boundary],
        bound_by: "",
    },
    Property {
        family: "CAR block backup",
        name: "INV_LinksFirst / INV_Once / INV_Whole / INV_SameAsHeld / INV_SegmentBound: a long history written segment by segment from checkpoints the first walk keeps between priorities writes every block once, after its links, the same file the first walk alone would write, holding one segment at a time; a link going up by key is written links-first",
        axis: Tla,
        anchor: "crates/database/db/src/backup/car_export/document.rs walk, segment; crates/database/db/src/backup/car_export/unordered.rs walk; crates/database/db/src/backup/car_export/run.rs write_documents",
        model_ref: "MC_BackupHistorySegments_{Green,Red_MidPriority,Red_FloorIncluded,Red_NoBrokenCheck}.cfg",
        tiers: &[Boundary],
        bound_by: "tools/integration-test/tests/testo/backup/long_history.rs a_document_with_a_long_history_exports_and_imports_whole; crates/database/db/tests/backup_history/main.rs an_exports_heap_does_not_grow_with_a_documents_history",
    },
    Property {
        family: "CAR block backup",
        name: "INV_MarkAfterData / INV_ExactlyOnce / INV_Complete / INV_LateAfterBefore / INV_OwnError / INV_RefusedNeverMerged / INV_Bounded / INV_HeadsBound / INV_MergedBounded / INV_RecordBounded / INV_HeldKeepsBatch / INV_DeferredMerged: a restore that merges documents a batch at a time marks a head's blocks merged only after its merge committed, applies each head once and finishes whole across a crash anywhere, merges a late head after every document before it, fails with the first failed document's own error in file order (a twice refused head, a genesis head lookup failure at assembly, or an ordinary head awaited and never held by the trailer, weighed with a later batch's refusal), runs every head's own checks, holds at most a batch and at most its head bound (for the count, one record over it is bounded by its own record cap; the byte bound splits its merges when they pass 16 MiB), and merges again alone a head its shared transaction could not judge",
        axis: Tla,
        anchor: "crates/database/db/src/backup/car_import/restore/batch.rs Restore::end_span, Restore::merge_pending, Restore::merge_pending_at_trailer, Restore::merge_pending_inner, Restore::merge_run, Restore::heads, Restore::awaited_failure; crates/database/db/src/backup/car_import/restore.rs Restore::block, Restore::holds, Restore::merge_awaited, Restore::merge_head, Restore::settle, Restore::mark_merged, Restore::flush, merge, applied; crates/database/db/src/merge/merge_handler/batch.rs try_restore_batch, process_block_in_txn",
        model_ref: "MC_BackupRestoreBatch_{Green,Green_Refused,Green_Crashed,Green_Deferred,Green_DeferRefused,Green_AwaitedHead,Green_MissingHead,Red_MarkBeforeMerge,Red_LateUnsettled,Red_BatchError,Red_AwaitedHead,Red_MissingHead,Red_SharedCheck,Red_Uncapped,Red_HeldEndsBatch,Red_DeferDropped}.cfg; MC_BackupRestoreHeads_{Green,Green_Over,Red_Uncapped}.cfg",
        tiers: &[Boundary],
        bound_by: "crates/database/db/tests/database/backup_batches.rs an_import_syncs_its_log_a_few_times_a_batch_not_per_document, a_batch_retries_a_head_a_governance_verdict_deferred, a_lone_head_that_defers_settles_rather_than_failing_the_import, an_import_revoked_mid_file_stops_with_its_refusal, an_import_answers_an_earlier_merge_failure_over_a_later_missing_head, an_import_answers_an_earlier_awaited_missing_head_over_a_later_refusal; crates/database/db/tests/database/backup_batches.rs an_import_that_refuses_every_document_merges_none_of_them, a_batch_retries_a_head_a_governance_verdict_deferred; crates/database/db/src/backup/car_import/restore.rs a_batch_never_holds_more_heads_than_the_bound, a_batch_holds_one_records_heads_together_over_the_bound, a_batch_is_bounded_before_a_head_joins_it, a_record_that_fills_a_batch_is_drained_inside_its_span; crates/database/db/src/merge/merge_handler/batch.rs a_restore_batch_whose_import_grant_is_revoked_merges_nothing; tools/integration-test/tests/testo/backup/car_import.rs an_import_whose_keys_are_missing_stops_on_its_first_document, a_cut_off_import_fails_and_the_whole_file_finishes_it, an_import_answers_the_first_failure_in_file_order_over_a_later_missing_head, an_import_answers_an_earlier_awaited_missing_head_over_a_later_refusal",
    },
];
