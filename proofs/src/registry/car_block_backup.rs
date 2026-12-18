use super::{Axis::*, Property, Tier::*};

/// The crates this family's models cover.
pub(super) const CRATES: &str = "db, blockstore, car (#3293)";

// The CAR codec's models anchor the code #4112 lands and the export's anchor
// `backup/car_export`, which #4113 lands, so those anchors name functions on
// disk. The restore (#4114, #4116) models anchor the merge a restore replays
// through, where that phase's code is still to land.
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
        anchor: "crates/database/db/src/merge/merge_handler/composite.rs process_composite_delta_merge; crates/database/db/src/merge/merge_handler/encryption.rs decrypt_block_data_from; crates/database/db/src/chunk/peer_delete.rs delete_verdict; crates/database/db/src/merge/merge_handler/batch.rs try_batch_merge; crates/database/db/src/block/heads/document.rs publish",
        model_ref: "MC_BackupRestoreOrder_{Green,Green_ChildFirst,Red_DataBeforeDefinition,Red_FieldDefAfterCollection,Red_NewerVersionFirst,Red_DataBeforeKey,Red_DataBeforeKeyGuarded,Red_CompositeBeforeField,Red_SignatureAfterBlock,Red_ChunkDeleteFirst,Red_NoAheadHold}.cfg",
        tiers: &[Boundary],
        bound_by: "",
    },
    Property {
        family: "CAR block backup",
        name: "INV_ExactlyOnce / INV_Complete / INV_NoRewalk / INV_ReimportNoOp / INV_LocalKept / PROP_Finishes: a restore run again after a crash or a lost merged mark skips exactly the frames whose blocks are finalized and whose relationships are reconciled, applies every delta once, retries lost marks, removes only relationships the chain revoked, finishes once crashes stop, and a second import of a finished backup changes nothing",
        axis: Tla,
        anchor: "crates/engine/blockstore/src/traits.rs put, mark_as_merged; crates/database/db/src/merge/merge_handler/batch.rs process_block_in_txn; crates/database/db/src/merge/merge_handler/field_ops.rs apply_field_op_once",
        model_ref: "MC_BackupRestoreResume_{Green,Red_SkipStored,Red_NoMergeGuard,Red_NoMarkRetry,Red_SkipIgnoresRecords,Red_WalkFinishedFrame,Red_InsertOnly,Red_SkipBeforeRemoval,Red_RemoveLocal,Red_ReimportReconciles}.cfg",
        tiers: &[Boundary],
        bound_by: "",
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
        anchor: "crates/database/db/src/backup/car_export/document.rs History::order, History::deletes; crates/database/db/src/backup/car_export/run.rs write_documents; crates/database/db/src/block/builder/write.rs write_document_blocks_with_inputs",
        model_ref: "BackupEmissionOrder (lake build)",
        tiers: &[Boundary],
        bound_by: "",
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
];
