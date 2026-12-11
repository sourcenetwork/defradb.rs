use super::{Axis::*, Property, Tier::*};

/// The crates this family's models cover.
pub(super) const CRATES: &str = "db, blockstore, p2p (#3293)";

// #4110 writes these models before the backup's code (#4112, #4113, #4114,
// #4116). Until that code lands, each anchor names the existing code the
// model leans on: the head sets and priorities an export reads, the pruning
// it must refuse, the merge a restore replays through, and the CAR framing
// the new codec follows. Each phase moves its anchor onto the code it adds.
pub(super) const PROPERTIES: &[Property] = &[
    Property {
        family: "CAR block backup",
        name: "INV_ClosedArchive / INV_PrunedRefused / INV_NoFalsePruned / no deadlock: an export read in one snapshot holds every block its documents' heads reach, refuses a document whose history was pruned, refuses none pruned only after it started, and never gets stuck",
        axis: Tla,
        anchor: "crates/database/db/src/block/heads/document.rs publish; crates/database/db/src/downsample/gc.rs prune_history_in; crates/database/db/src/collection/ops/prune_history.rs prune_doc_in; crates/database/db/src/block/cleanup.rs delete_owned_commit",
        model_ref: "MC_BackupSnapshot_{Green,Red_NoSnapshot,Red_NoPrunedCheck,Red_RefusedNeedsEntry}.cfg",
        tiers: &[Boundary],
        bound_by: "",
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
        anchor: "crates/database/p2p/src/sync/car.rs read_varint, write_varint, decode_car",
        model_ref: "CarSection (lake build)",
        tiers: &[Boundary],
        bound_by: "",
    },
    Property {
        family: "CAR block backup",
        name: "frames_reads_original / cut_boundaries_singletons / seek_offset_reads_rest: separated frames cut anywhere read back as the original stream, and a reader seeking to the seek table's compressed offset for frame k decodes exactly the rest",
        axis: Lean,
        anchor: "crates/database/p2p/src/sync/car.rs decode_car",
        model_ref: "BackupFrames (lake build)",
        tiers: &[Boundary],
        bound_by: "",
    },
    Property {
        family: "CAR block backup",
        name: "names_lt / sort_is_topological / encryption_first: emitting a document's blocks by (priority, kind) puts every block before the blocks that name it",
        axis: Lean,
        anchor: "crates/database/db/src/block/builder/write.rs write_document_blocks_with_inputs",
        model_ref: "BackupEmissionOrder (lake build)",
        tiers: &[Boundary],
        bound_by: "",
    },
];
