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
        anchor: "crates/database/db/src/backup/car_import/restore.rs Restore::flush, Restore::merge_awaited, Restore::merge_head, Restore::settle, Restore::mark_merged, Restore::created; crates/database/db/src/backup/car_import/restore/batch.rs Restore::end_span, Restore::merge_pending, Restore::merge_run, Restore::heads; crates/database/db/src/backup/car_import/record.rs record, imported, genesis_mark, doc_mark, collection_mark, caller_value, has_genesis_mark, held_by_other; crates/database/db/src/backup/pending.rs awaits_import, release, release_in, ImportTurns::remember, ImportTurn::take, ImportTurn::end; crates/engine/storage/src/stores/blockstore.rs import_marker_value, marker_imported; crates/database/db/src/merge/merge_handler/dispatch.rs release_from_import; crates/database/db/src/backup/car_import/run.rs import; crates/database/db/src/block/orphan_gc.rs decide_orphans, decide_in; crates/database/db/src/backup/car_import/state.rs store_relationships; crates/database/db/src/merge/governance/sweep.rs sweep_unmerged_governed, sweep_candidate; crates/database/db/src/merge/merge_handler/batch.rs process_block_in_txn; crates/database/db/src/merge/merge_handler/field_ops.rs apply_field_op_once",
        model_ref: "MC_BackupRestoreResume_{Green,Green_OrphanSweep,Red_SkipStored,Red_StoreMerged,Red_NoPendingGuard,Red_DropPendingOnRefusal,Red_GcIgnoresPending,Red_PendingKeyOutlivesMerge,Red_ReleaseWhileImporting,Red_NoReleaseAtEnd,Red_NoRetagHeld,Red_NoTurnGuard,Red_NoMergeGuard,Red_NoMarkRetry,Red_SkipIgnoresRecords,Red_WalkFinishedFrame,Red_InsertOnly,Red_SkipBeforeRemoval,Red_RemoveLocal,Red_PeerRecheckMissing,Red_NoRecheckAfterRefusal,Red_ReimportReconciles}.cfg",
        tiers: &[Boundary],
        bound_by: "tools/integration-test/tests/testo/backup/car_import.rs a_cut_off_import_fails_and_the_whole_file_finishes_it, an_import_into_a_node_with_data_adds_and_a_second_changes_nothing, an_import_from_before_a_purge_restores_the_document_a_later_backup_purged, a_peer_brings_an_update_a_refused_import_held; crates/database/db/tests/database/backup_import.rs the_sweep_forwards_no_block_a_refused_import_left_unmerged, the_orphan_sweep_leaves_what_a_running_import_stored, the_orphan_sweep_reclaims_what_a_refused_import_left, a_head_a_refused_import_left_is_the_peers_once_a_peer_sends_it, the_orphan_sweep_leaves_a_block_a_peer_fetched_that_a_running_import_needs, a_peer_merge_left_unmerged_while_an_import_runs_leaves_the_block_the_imports; crates/database/db/src/block/orphan_gc/tests.rs a_decision_an_import_began_under_does_not_commit; crates/database/db/src/backup/pending/tests.rs a_release_an_import_began_under_does_not_commit, the_last_import_to_end_releases_what_peers_deferred, a_full_deferred_list_drops_its_oldest; crates/database/db/tests/database/backup_import.rs a_block_a_peer_deferred_while_an_import_ran_is_the_peers_once_it_ends",
    },
    Property {
        family: "CAR block backup",
        name: "INV_RecordAfterBackfill / INV_AbortedUnrecorded / INV_CompletedSettled: an import awaits every unfinished active-version index backfill before recording completion, and an aborted upload settles completed pending spans without recording the archive",
        axis: Tla,
        anchor: "crates/database/db/src/backup/car_import/state.rs activate, built; crates/database/db/src/index/backfill.rs await_index_backfills, check_backfill_settled; crates/database/db/src/backup/car_import/restore.rs Restore::abort, Restore::settle_pending; crates/database/db/src/backup/car_import/upload.rs BackupUpload::abort; crates/database/db/src/backup/car_import/run.rs feed_upload",
        model_ref: "MC_BackupRestoreFinish_{Green,Red_BackfillNotAwaited,Red_AbortSkipsSettle,Red_AbortRecords}.cfg",
        tiers: &[Boundary],
        bound_by: "crates/database/db/tests/database/backup_import.rs an_import_awaits_an_unfinished_index_backfill_before_recording_completion, an_aborted_import_settles_completed_spans_and_leaves_the_archive_unrecorded",
    },
    Property {
        family: "CAR block backup",
        name: "INV_OwnCreatedOnly / INV_ActivatedVersionMatches / INV_CollectionMarkCaller: a created mark carries the importing caller's identity and is written once, a relationship is restored only on an object marked for the same caller, an active collection version activates only when the node stores that version under the collection the backup names, and the collection mark carries the activating caller",
        axis: Tla,
        anchor: "crates/database/db/src/backup/car_import/record.rs caller_value, genesis_mark, doc_mark, collection_mark, has_genesis_mark, held_by_other; crates/database/db/src/backup/car_import/restore.rs Restore::created, Restore::flush; crates/database/db/src/backup/car_import/restore/batch.rs Restore::heads; crates/database/db/src/backup/car_import/state.rs store_relationships, activate_unserved; crates/database/db/src/backup/error.rs BackupError::CollectionVersionMismatch",
        model_ref: "MC_BackupCreatedMark_{Green,Red_CallerIgnored,Red_VersionIgnored,Red_Overwrite}.cfg",
        tiers: &[Boundary],
        bound_by: "tools/integration-test/tests/testo/backup/car_import.rs an_import_refuses_relationships_another_caller_created_on_a_cut_off_run, an_import_refuses_a_version_record_naming_another_collection, a_cut_off_imports_mark_stays_with_its_caller",
    },
    Property {
        family: "CAR block backup",
        name: "caller_value_anonymous / named_value_ne_anonymous / same_caller_restores / other_caller_refused / absent_mark_refused / anonymous_mark_is_present / anonymous_mark_not_absent / old_accepts_another_caller / absent_mark_create_allowed / same_caller_create_allowed / other_caller_create_refused / store_from_absent / flush_keeps_first_writer / other_caller_neither_claims_nor_overwrites / flushed_mark_owner_writes_doc_mark / flushed_mark_refuses_other / old_overwrite_loses_creator / mismatch_refused / missing_version_refused / unreadable_version_refused / matching_unserved_activates / matching_served_keeps / matching_served_clashes / old_activates_mismatch / activated_mark_is_callers / activated_mark_refuses_other",
        axis: Lean,
        anchor: "crates/database/db/src/backup/car_import/record.rs caller_value, has_genesis_mark, held_by_other; crates/database/db/src/backup/car_import/restore.rs Restore::flush, Restore::created; crates/database/db/src/backup/car_import/restore/batch.rs Restore::heads; crates/database/db/src/backup/car_import/state.rs store_relationships, activate_unserved; crates/database/db/src/backup/error.rs BackupError::CollectionVersionMismatch",
        model_ref: "BackupCreatedMark (lake build)",
        tiers: &[Boundary],
        bound_by: "tools/integration-test/tests/testo/backup/car_import.rs an_import_refuses_relationships_another_caller_created_on_a_cut_off_run, an_import_refuses_a_version_record_naming_another_collection, a_cut_off_imports_mark_stays_with_its_caller",
    },
    Property {
        family: "CAR block backup",
        name: "INV_ChainComplete / INV_NoOldResent / INV_ExactIncrement / INV_OnlyPresentCarried / INV_UnconditionalNoOldResent: an incremental backup walks two frontiers, one from the heads now and one from the heads its parent names, carries every new block the old one has not reached (a late peer block of any priority included) and holds no block the node does not; when every link goes to a lower or equal priority (Ordered) no chain block is resent and the walk is exact, while a peer-written priority inversion in the chain may carry a harmless chain block again, witnessed by the RED unconditional no-resend run",
        axis: Tla,
        anchor: "crates/database/db/src/backup/car_export/diff.rs carried, Diff::run; crates/database/db/src/backup/car_export/run.rs write_documents, write_chunk_deletes; crates/database/db/src/backup/car_export/document.rs walk, segment; crates/database/db/src/backup/car_export/unordered.rs walk",
        model_ref: "MC_BackupIncremental_{Green,Green_PriorityInversion,Red_StopAtOldHeads,Red_PriorityCutoff,Red_NoOldSide,Red_PriorityInversionResends}.cfg",
        tiers: &[Boundary],
        bound_by: "tools/integration-test/tests/testo/backup/car_incremental.rs an_incremental_holds_exactly_the_blocks_its_parent_lacks; crates/database/db/tests/database/backup_incremental.rs an_incremental_carries_a_late_peer_block_at_its_priority",
    },
    Property {
        family: "CAR block backup",
        name: "INV_NoGrantOnRecreated / INV_LiveDocumentKeepsGrant: a purge clears a document's backup creation marks, so an unchanged incremental restores no relationship on a document recreated under the same DocID, while a live document the chain created keeps its grant",
        axis: Tla,
        anchor: "crates/database/db/src/collection/ops/purge.rs purge_rows, invalidate_created_marks, genesis_cid; crates/database/db/src/backup/car_import/state.rs store_relationships, mark; crates/database/db/src/backup/car_import/restore.rs Restore::created; crates/database/db/src/backup/car_import/record.rs genesis_mark, doc_mark",
        model_ref: "MC_BackupCreatedMarks_{Green,Red_KeepStaleMarks}.cfg",
        tiers: &[Boundary],
        bound_by: "tools/integration-test/tests/testo/backup/car_incremental.rs an_unchanged_incremental_does_not_restore_a_grant_on_a_recreated_document, a_chain_over_a_private_document_imports_with_its_relationships",
    },
    Property {
        family: "CAR block backup",
        name: "INV_RestoredIsLiveEntries / INV_LocalUpdateKept / INV_NoInventedHead: a file holds an entry only for the documents it changed, an incremental names a purged document with an empty-head (headless) entry, and an add-only restore applies each file's live head along the files while skipping headless and omitted entries, so an unchanged document is the chain's, a local update no later live entry replaces survives and a source purge deletes nothing on the target, while a restore that deletes on a headless entry loses the local update",
        axis: Tla,
        anchor: "crates/database/db/src/backup/car_export/chain.rs Merge, ChainView, check; crates/database/db/src/backup/car_export/run.rs write_documents, write_collections; crates/database/db/src/backup/car_export/compact.rs gather; crates/database/db/src/backup/car_import/restore.rs Restore::record, Restore::created",
        model_ref: "MC_BackupEntries_{Green,Red_LastFileOnly,Red_FirstFileOnly,Red_DeletesOnPurge}.cfg",
        tiers: &[Boundary],
        bound_by: "tools/integration-test/tests/testo/backup/car_incremental.rs restoring_a_chain_equals_a_full_backup; crates/database/db/tests/database/backup_incremental.rs an_incremental_after_a_small_change_is_a_small_fraction_of_a_full_backup, a_chunked_document_the_chain_holds_is_inherited",
    },
    Property {
        family: "CAR block backup",
        name: "INV_AcceptedIsChain: a chain is accepted exactly when its first file is a full backup with no parents and every later one an incremental whose parents are the trailer CIDs of the files before it, its collections and its node the first's",
        axis: Tla,
        anchor: "crates/database/db/src/backup/car_check/verify.rs Verifier::chain, Verifier::check_chain; crates/database/db/src/backup/car_export/chain.rs check; crates/database/db/src/backup/car_export/compact.rs compact; crates/entry-points/cli/src/commands/backup/mod.rs VerifyArgs::execute, chain_error",
        model_ref: "MC_BackupChain_{Green,Red_NoKindCheck,Red_NoParentCheck,Red_LooseParents}.cfg",
        tiers: &[Boundary],
        bound_by: "tools/integration-test/tests/testo/backup/car_incremental.rs a_chain_with_a_gap_is_refused",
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
        name: "carried_of_new / not_carried_of_chain_when_no_resend / carried_is_difference_when_no_resend / resent_only_chain / carried_is_new_or_resent / closure_idempotent / parents_roundtrip / parseParent_bad_version_refused / parseParent_trailing_refused / parent_is_last / base_is_first / liveStateOf_not_purge / live_state_keeps_later / live_state_of_unnamed / purge_does_not_supersede / omission_keeps_head / restore_keeps_local_update / restore_keeps_local_update_after / restore_eq_live_state_of / last_file_only_loses / first_file_only_loses: a chain's blocks are closed under links, a new block is always carried while a chain block is carried again only when a priority-inverted link resent it, so with no resend the incremental is exactly its own heads' closure minus the chain's closure and a resend is always a harmless chain block; a chain's parents round-trip as CBOR byte strings each holding one CID's exact bytes in order, refusing malformed CID versions and trailing bytes, its base first and newest last, and the chain's state is the last entry for each document, which reading the newest file alone loses",
        axis: Lean,
        anchor: "crates/database/db/src/backup/car_export/chain.rs check, same_heads, ChainView, Merge; crates/database/db/src/backup/car_export/diff.rs carried; crates/database/db/src/backup/car_import/restore.rs Restore::record; crates/building-blocks/car/src/record/header.rs HeaderRecord::encode, HeaderRecord::decode; crates/building-blocks/car/src/record/cid_bytes.rs parse, list",
        model_ref: "BackupChain (lake build)",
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
    Property {
        family: "CAR block backup",
        name: "step_inv / run_stop_exists / final_order / checkpoint_good_of_walk / segment_walk_emits_band / Bands.emit_asc / Bands.emit_exact: one collection-history walk step keeps its invariants and a stopped walk pops every reachable block once, highest key first; a checkpoint's frontier reaches exactly the reachable blocks at or below its top; a segment walk from a checkpoint down to the next checkpoint's top emits that band oldest first, each block once; and emitting the bands from the lowest up covers every reachable block once, oldest first",
        axis: Lean,
        anchor: "crates/database/db/src/backup/car_export/dag.rs Frontier::hold, Frontier::top, Frontier::pop, Frontier::expand, segment_blocks, plan_collection, segment; crates/database/db/src/backup/car_export/run.rs write_collections",
        model_ref: "BackupCollectionSegments (lake build)",
        tiers: &[Boundary],
        bound_by: "",
    },
    Property {
        family: "CAR block backup",
        name: "INV_SealAfterClaims / INV_TrailerAfterSections / INV_KeysBeforeFirstByte / INV_AcceptedNeedsBoth / INV_NoReleaseUnverified / INV_AcceptedIsSound: a seal is made only over claims the writer froze, its trailer published only after every section, its encryption keys prepared before the first byte is written, and a reader accepts a file only once its digest checks and its seal, where it has one, verified: an unsealed file is accepted on its digest, never on no check at all, and no file is released unverified",
        axis: Tla,
        anchor: "crates/building-blocks/car/src/writer.rs ArchiveWriter::claims, ArchiveWriter::finish_with; crates/database/db/src/backup/seal.rs NodeSigner, seal_with, verify, verify_as; crates/database/db/src/backup/crypt.rs Cipher::parse, Identities::load, choose; crates/database/db/src/backup/car_check/verify.rs Verifier::signed_by, VerifyFile::finish; crates/database/db/src/backup/car_import/restore.rs Restore::drain",
        model_ref: "MC_BackupSeal_{Green,Red_SealBeforeClaims,Red_SealBeforeDigest,Red_UnsealedBeforeDigest,Red_KeysLate,Red_ReleaseBeforeVerify}.cfg",
        tiers: &[Boundary],
        bound_by: "tools/integration-test/tests/testo/backup/car_crypt.rs verify_names_the_signer_and_holds_the_file_to_it, a_key_a_file_no_longer_needs_is_refused, a_chain_may_mix_encrypted_and_plaintext_files, verify_reports_an_unsealed_file_and_a_signer_needs_one, a_tampered_seal_fails_verify_and_the_import; crates/database/db/tests/database/backup_crypt.rs a_key_a_file_does_not_need_or_does_not_match_is_refused, a_seal_over_other_claims_or_by_another_key_does_not_verify, a_file_cut_anywhere_in_its_plaintext_is_truncated, a_file_whose_header_does_not_parse_is_corrupt, a_registered_remote_signer_seals_an_export_and_a_missing_one_refuses",
    },
    Property {
        family: "CAR block backup",
        name: "domain_bytes / domain_length / u64le_injective / message_length / message_drop / message_injective / seal_domain_disjoint / sealed_roundtrip / unsealed_roundtrip / unsealed_compatible / seal_signs_trailer_digest / decode_seal_shape / seal_names_claims / digest_names_one_file: a seal's message is the 22-byte domain, then the trailer's blocks and bytes little-endian, then its 32-byte digest, 70 bytes at fixed offsets, so distinct claims give distinct messages and no message can be a block's; a sealed trailer reads back as written and an unsealed one stays compatible with an older reader, and the digest commits to one file's sections",
        axis: Lean,
        anchor: "crates/building-blocks/car/src/trailer.rs SEAL_DOMAIN, Seal, seal_message",
        model_ref: "BackupSeal (lake build)",
        tiers: &[Boundary],
        bound_by: "",
    },
    Property {
        family: "CAR block backup",
        name: "INV_NoRefusal / INV_RelationsRestored / INV_DocRelationApplied / INV_PreludeBeforeBody / INV_ServedKept / INV_OwnedServedReconciled: a restore names a version's policy and marks it branchable before activation serves it (or a plain served version is refused), writes the record's relation metadata and field order to the stored version before activation serves it, reconciles a served version an import activated when a later chain file or corrected retry supplies metadata while leaving an operator-declared served version untouched, and runs the prelude before any document merges, so every relation field the record carries is in place when its document resolves it",
        axis: Tla,
        anchor: "crates/database/db/src/backup/car_import/restore.rs Restore::prelude, Restore::body, Restore::record; crates/database/db/src/backup/car_import/state.rs name_policies, mark_branchable, relate, relate_field, order_fields, place, activate, activate_unserved; crates/database/db/src/backup/mod.rs activated_collection_key",
        model_ref: "MC_BackupRelationRestore_{Green,Green_Served,Green_Owned_Served,Red_RelateAfterActivate,Red_BodyBeforeRelate,Red_BranchableAfterActivate,Red_PoliciesAfterActivate,Red_RelateOverwritesServed,Red_SkipsOwnedServed}.cfg",
        tiers: &[Boundary],
        bound_by: "tools/integration-test/tests/testo/backup/relations.rs a_one_to_many_is_described_the_same_after_an_empty_node_import, a_patched_circular_members_self_reference_keeps_its_id, a_secondary_relations_id_field_reads_the_same, an_import_into_a_node_that_declared_the_sdl_leaves_it_as_it_served, a_chain_restores_relation_metadata_the_head_supplies_for_a_served_version, a_corrected_retry_reconciles_relation_metadata_activated_by_a_failed_stream; crates/database/db/src/backup/car_import/state.rs a_relation_field_no_block_carries_is_refused_by_name, a_carried_field_is_restored_in_the_stated_order",
    },
    Property {
        family: "CAR block backup",
        name: "encode_set_only_for_a_member / encode_relations_only_when_present / decodeVersion_encode / decodeSet_null / decodeRelation_null_shape / decodeRelations_null / decodeSetBody_refuses_a_short_body / customOf_refuses_a_non_text_name / decodeUncarried_refuses_a_null_name / encode_order_only_with_relations / lookup_field_order_after_relations / relateField_adds_the_missing_field / relateField_restores_the_array_flag / restoreMetadata_has_the_uncarried_field / restoreMetadata_sorted / decodeVersion_encode_restores / restoreWithoutAdding_lacks_the_uncarried_field / restoreWithoutOrder_keeps_the_blocks_order: a version's record writes `collectionSet` only for a set member and `relations` only for a version that has one, so a version with neither is the bytes it was before these keys existed; every value written reads back as itself — a target, an uncarried field with or without a custom CRDT name, a relation with or without a shape, a list of them and a set body — so a version's set and its relations round-trip; and an explicit `null`, which names no set and no field, is refused rather than read as absent, as is a custom CRDT name that is not text, since with no name the field's code would be read as a native CRDT's; restoring the record onto a version the blocks rebuilt adds every relation field no block carried with the record's shape (`relateField_adds_the_missing_field`, `restoreMetadata_has_the_uncarried_field`), places the fields in the record's order (`restoreMetadata_sorted`) and round-trips (`decodeVersion_encode_restores`), so dropping `relate_field` loses the added field (`restoreWithoutAdding_lacks_the_uncarried_field`) and dropping `order_fields` loses the stated order (`restoreWithoutOrder_keeps_the_blocks_order`)",
        axis: Lean,
        anchor: "crates/building-blocks/car/src/record/state.rs VersionState, RelationField, UncarriedField, CollectionSetRef, FieldTarget; crates/database/db/src/backup/car_export/state.rs versions, relations, carried_by_a_block, target; crates/database/db/src/backup/car_import/state.rs relate, relate_field, reconcile_relation_array, order_fields, place",
        model_ref: "BackupVersionState (lake build)",
        tiers: &[Boundary],
        bound_by: "tools/integration-test/tests/testo/backup/relations.rs a_circular_pair_is_described_the_same_after_an_empty_node_import, a_one_to_many_is_described_the_same_after_an_empty_node_import, a_patched_one_to_many_is_described_the_same_after_an_empty_node_import, a_patched_self_reference_is_described_the_same_after_an_empty_node_import, a_primary_array_relation_round_trips_as_a_list, an_import_into_a_node_that_declared_the_sdl_leaves_it_as_it_served; crates/building-blocks/car/tests/version.rs a_collection_set_and_a_versions_relations_round_trip_and_read_absent, a_targets_and_uncarried_fields_inner_keys_are_lower_camel_case; crates/database/db/src/backup/car_import/state.rs a_relation_field_no_block_carries_is_refused_by_name, a_carried_field_is_restored_in_the_stated_order",
    },
    Property {
        // #4796: restoring is a node administration operation. Every block
        // of the backup merges through one handler with no document access
        // control hook, for documents the node held as for those it
        // creates; only `backup-import`, checked again in each write
        // transaction and in the one that records the import, or a forged
        // relationship on what another caller's import created, stops the
        // import. A relationship on what the node held is never written:
        // accepted when the node holds it as it stands (a read for update,
        // validated though its transaction writes nothing), skipped and
        // reported otherwise, never recorded as the import's, and still the
        // file's when its revocations are worked out. Whether the node holds
        // a document is decided again in each transaction merging it.
        family: "CAR block backup",
        name: "INV_OnlyNacOrForgeryStops / INV_HeldLikeCreated / INV_NacOnly / INV_RecordNacOnly / INV_AddOnly / INV_GrantsOnlyOnCreated / INV_NoStaleAccept / INV_Reported / INV_RecordsOnlyAdded / INV_RevokesChain / INV_CreatedOwned / INV_FileHeldStays / PROP_Ends: an admin's restore ends only when node access control stops it or the file carries a forged relationship, never because document access control rejected a block of a document the node held; it reaches its relationships and its record with every block merged, held and created documents alike; nothing merges, no relationship is written and nothing is recorded after backup-import is revoked; neither the import nor a later incremental's revocation pass takes a block or relationship the node held; the node gains relationships only on what this caller's imports created; no relationship is accepted that the node no longer held at commit; every skipped relationship is reported; the import records as added only what it added; a relationship the chain added on what it created and the file no longer holds is revoked, while one on a document no longer marked created (purged and added again) is the node's own and stays; no relationship the file holds is revoked, whether the import stored, accepted or skipped it; a document the backup creates, one purged from a @branchable collection whose blocks the node keeps merged and one the node purges after its record arrived and before its merge among them, has its owner once the import is recorded; and the import always ends",
        axis: Tla,
        anchor: "crates/database/db/src/backup/car_import/restore.rs Restore::new, Restore::created, Restore::merge_head, merge, applied, Restore::flush_relationships, Restore::revoked, Restore::end; crates/database/db/src/backup/car_import/restore/batch.rs Restore::merge_run, Restore::merge_one, Restore::merge_deferred_one, Restore::heads; crates/database/db/src/backup/car_import/held.rs ImportMerges::begin, created_since; crates/database/db/src/backup/car_import/state.rs store_relationships, mark, Restored; crates/engine/acp/src/zanzibar/store/transaction.rs TransactionZanzibarStore::has_relationship_for_update; crates/engine/storage/src/corekv/traits.rs Reader::get_for_update; crates/database/db/src/backup/car_import/report.rs ImportReport::skip; crates/database/db/src/backup/car_import/record.rs record, owned; crates/database/db/src/merge/merge_handler/mod.rs ImportWrite, DbMergeHandler::with_import; crates/database/db/src/merge/merge_handler/dispatch.rs run_attempt; crates/database/db/src/merge/merge_handler/batch.rs run_attempt; crates/database/db/src/backup/access.rs allowed_in",
        model_ref: "MC_BackupRestoreAdmin_{Green,Red_PeerChecks,Red_NoRecheck,Red_NoRecordRecheck,Red_NoDrain,Red_NoMarkCheck,Red_UnvalidatedRead,Red_HeldRecorded,Red_BlindRevoke,Red_HeldByMergedMark,Red_Unreported,Red_UncountedFile,Red_HeldAtRecord}.cfg",
        tiers: &[Boundary],
        bound_by: "tools/integration-test/tests/testo/backup/car_import.rs an_import_merges_an_update_to_a_held_document_its_signer_may_not_make, an_import_merges_an_update_to_a_held_document_with_no_registration, an_import_skips_a_collection_relationship_on_a_collection_the_node_held, an_import_skips_a_relationship_on_a_document_it_did_not_create, an_import_refuses_relationships_another_caller_created_on_a_cut_off_run, a_cut_off_imports_mark_stays_with_its_caller, an_import_restores_the_owner_of_a_document_purged_from_a_branchable_collection, a_second_backup_naming_another_owner_for_a_held_document_grants_nothing; tools/integration-test/tests/testo/backup/car_incremental.rs an_unchanged_incremental_does_not_restore_a_grant_on_a_recreated_document, an_incremental_leaves_a_grant_the_node_made_on_a_recreated_document; tools/integration-test/tests/testo/backup/node_access.rs an_import_whose_permission_is_revoked_while_it_runs_stops; tools/integration-test/tests/testo/backup/local_import.rs a_local_import_prints_the_relationships_it_skipped; crates/database/db/src/backup/car_import/state.rs a_relationship_revoked_before_its_accepting_write_commits_is_skipped; crates/database/db/src/backup/car_import/restore.rs a_relationship_the_file_holds_is_never_revoked, a_document_purged_before_its_merge_comes_back_with_its_owner, a_document_purged_before_its_late_heads_merge_comes_back_with_its_owner; crates/engine/storage/src/corekv/backends/regolith/retry.rs a_write_free_attempts_read_for_update_conflicts_with_an_update_of_it; crates/entry-points/ffi/src/backup/tests.rs an_import_reports_a_relationship_it_skips",
    },
    Property {
        // #4816: a backup holds its relationships after every document, so
        // an import commits a document it creates before its owner lands,
        // and local document access control holds a document with no owner
        // public. Each document, and each `@branchable` collection, the import
        // creates under a policy carries an awaited-owner mark, written before
        // its merge commits, that local document access control honours; a run
        // of the file takes the marks away only once every relationship of it
        // is stored, and a stopped or refused run never does; a purge does.
        family: "CAR block backup",
        name: "INV_NeverWider / INV_OpenOnFinish / INV_ChainedStaysOpen / INV_OwnersLand / INV_RefusedStaysClosed / PROP_Ends / PROP_Finishes: no document an import creates is ever readable by a stranger the backup does not let read it, during the upload, after a stopped upload, or after a relationship transaction past the first is refused; a document the backup leaves public is public once the import is recorded; a document an earlier file of the chain created keeps its access during an incremental; every owner lands before the import is recorded; the import ends, and a later run of the unforged file ends recorded",
        axis: Tla,
        anchor: "crates/database/db/src/backup/car_import/restore/batch.rs Restore::heads, Restore::stage_created, Restore::merge_runs; crates/database/db/src/backup/car_import/restore.rs Restore::created, Restore::flush, Restore::end, Restore::stopped, Restore::abort; crates/database/db/src/backup/car_import/held.rs ImportMerges::begin, ImportMerges::created_since; crates/database/db/src/backup/car_import/awaited.rs write, release; crates/database/db/src/backup/car_import/state.rs store_relationships, activate_unserved; crates/database/db/src/collection/acp.rs release_purged_doc_objects; crates/engine/acp/src/zanzibar/acp/document_acp.rs ZanzibarDocumentACP::check_doc_access, ZanzibarDocumentACP::document_registration, ZanzibarDocumentACP::is_doc_unregistered; crates/engine/acp/src/zanzibar/store/transaction.rs TransactionZanzibarStore::awaits_owner, TransactionZanzibarStore::await_owner, TransactionZanzibarStore::release_owner, TransactionZanzibarStore::forget_awaited, TransactionZanzibarStore::delete_policy, TransactionZanzibarStore::policy_key_prefixes; crates/engine/acp/src/zanzibar/store/persistent.rs PersistentZanzibarStore::delete_policy",
        model_ref: "MC_BackupRestorePrivate_{Green,Green_Forged,Red_NoMark,Red_MarkAfter,Red_Unhonoured,Red_EarlyRelease,Red_ReleaseOnStop,Red_ReleaseOnRefusal,Red_NoRelease,Red_MarkChained,Red_PurgeUnclosed}.cfg",
        tiers: &[Boundary],
        bound_by: "tools/integration-test/tests/testo/backup/car_import.rs a_document_an_import_creates_is_never_public_while_the_import_runs, a_stopped_imports_documents_stay_closed_until_its_caller_finishes_it, a_purged_document_a_stopped_import_created_awaits_nothing_once_added_again, a_stopped_imports_branchable_documents_stay_closed_until_its_caller_finishes_it, a_branchable_collection_an_import_creates_shows_no_commit_before_its_owner_lands, an_incremental_never_closes_a_document_an_earlier_file_created, a_relationship_refused_past_the_first_64_leaves_no_created_document_public, a_document_another_callers_stopped_run_marked_stays_closed_after_a_refusal, a_finished_run_keeps_closed_what_a_purge_let_another_run_create_again; crates/database/db/src/backup/car_import/restore.rs a_document_purged_before_its_merge_comes_back_with_its_owner, a_document_purged_before_its_late_heads_merge_comes_back_with_its_owner",
    },
    Property {
        // #4816: an export of a node where an import is unfinished. The
        // export writes each lock left as an `awaited` record naming the
        // unfinished file, and the import of that export writes it again
        // under that file, with its created marks, before it releases its
        // own: what the unfinished import created stays closed on the new
        // node until the same caller imports the unfinished file there.
        family: "CAR block backup",
        name: "INV_NeverWider / INV_HeldKeepsAccess / INV_OwnerOnFinish / PROP_Ends: a document an unfinished import created is readable by nobody on a node that imports an export of it until its owner lands there; a document that node held keeps its access; the same caller's import of the unfinished file there lands the owner and takes the lock away",
        axis: Tla,
        anchor: "crates/database/db/src/backup/car_export/run.rs write, write_awaited, genesis_of; crates/database/db/src/backup/car_export/compact.rs gather, write; crates/database/db/src/backup/car_import/restore.rs Restore::record, Restore::flush_carried, Restore::end; crates/database/db/src/backup/car_import/awaited.rs carry, release; crates/engine/acp/src/zanzibar/store/transaction.rs TransactionZanzibarStore::awaits_owner_for; crates/database/db/src/backup/car_import/state.rs mark, store_relationships",
        model_ref: "MC_BackupRestoreCarriedLock_{Green,Green_OtherCaller,Green_Held,Red_DropLock,Red_LateCarry,Red_CarryHeld,Red_NoMarks}.cfg",
        tiers: &[Boundary],
        bound_by: "tools/integration-test/tests/testo/backup/car_import.rs an_export_carries_an_unfinished_imports_locks_to_a_fresh_node, a_carried_lock_opens_once_its_file_is_imported_on_the_new_node, a_branchable_collections_lock_is_carried_by_an_export, a_later_file_keeps_a_carried_lock_until_its_holder_is_imported",
    },
    Property {
        family: "CAR block backup",
        name: "decode_encode / encode_no_genesis_key / encode_genesis_key / decode_absent_genesis_is_a_collection / decode_refuses_a_null_genesis / decode_refuses_a_text_holder / admitted_awaited_only_in_major_two / admitted_other_kinds: an awaited record reads back as written, a collection's with no genesis key, a null genesis and a holder that is not a CID refused, and the record read only in a major 2 file",
        axis: Lean,
        anchor: "crates/building-blocks/car/src/record/state.rs AwaitedState; crates/building-blocks/car/src/record/cid_bytes.rs optional; crates/building-blocks/car/src/record/header.rs FORMAT_MAJOR_AWAITED, known_major, HeaderRecord::with_awaited; crates/building-blocks/car/src/reader.rs push_state; crates/building-blocks/car/src/writer.rs ArchiveWriter::record",
        model_ref: "BackupAwaitedState (lake build)",
        tiers: &[Boundary],
        bound_by: "crates/building-blocks/car/tests/awaited.rs an_awaited_record_reads_back_as_written_in_a_major_two_file, a_collections_awaited_record_writes_no_genesis_key, a_null_genesis_is_refused_rather_than_read_as_a_collection, a_major_one_writer_refuses_an_awaited_record, a_reader_refuses_an_awaited_record_in_a_major_one_file",
    },
    Property {
        // #4816: two runs of one file at once. A run notes whether a
        // document is fresh as its record arrives, but the write that
        // records what the document awaits re-reads, in its own
        // transaction, whether the document is merged, so a run that
        // stalled while the other merged, released and recorded leaves no
        // record behind (AGENTS.md section 8: no decision on a read outside
        // the write it decides).
        family: "CAR block backup",
        name: "INV_NeverWider / INV_OpenOnFinish: with two runs of one backup file at once, the document the backup gives an owner is never readable by a stranger, and once the file is recorded and both runs are over the document the backup leaves public is public",
        axis: Tla,
        anchor: "crates/database/db/src/backup/car_import/awaited.rs write; crates/database/db/src/backup/car_import/restore.rs Restore::created, Restore::flush, Restore::end, Restore::stopped; crates/database/db/src/backup/car_import/restore/batch.rs Restore::stage_created",
        model_ref: "MC_BackupRestorePrivateRuns_{Green,Red_DecideOutside}.cfg",
        tiers: &[Boundary],
        bound_by: "tools/integration-test/tests/testo/backup/car_import.rs a_stalled_run_records_nothing_on_what_a_finished_run_merged, a_stopped_import_keeps_closed_what_a_branchable_purge_removed",
    },
];
