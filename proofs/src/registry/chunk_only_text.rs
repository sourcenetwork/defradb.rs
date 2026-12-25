use super::{Axis::*, Property, Tier::*};

/// The crates this family's models cover.
pub(super) const CRATES: &str = "chunk-split, schema, db, query, crdt";

pub(super) const PROPERTIES: &[Property] = &[
    Property {
        family: "Chunk only text",
        name: "INV_SettledPeersAgree / INV_SettledSameChunkIds / INV_NoLostEdit / INV_JoinIsText / INV_NoChunkWithoutParent / INV_NoStrayChunk / INV_ChunksBounded / INV_NoMergeableNeighbours",
        axis: Tla,
        anchor: "crates/database/db/src/chunk/id.rs chunk_doc_id; crates/database/db/src/chunk/rebuild.rs reconcile, remove_all; crates/database/db/src/chunk/sync/mod.rs ChunkWrites::sync_chunks, ChunkWrites::delete_all; crates/engine/query/src/plan/chunk_parent.rs parent_hashes; crates/building-blocks/chunk-split/src/split/mod.rs split; crates/foundation/schema/src/chunk.rs ChunkedField; crates/building-blocks/crdt",
        model_ref: "MC_ChunkOnlyText_Green.cfg / MC_ChunkOnlyText_Red_KeepList.cfg / MC_ChunkOnlyText_Red_NoCascade.cfg / MC_ChunkOnlyText_Red_NoPack.cfg / MC_ChunkOnlyText_Red_NoSplit.cfg / MC_ChunkOnlyText_Red_NoTextMerge.cfg / MC_ChunkOnlyText_Red_OwnCut.cfg / MC_ChunkOnlyText_Red_PeerIds.cfg",
        tiers: &[Boundary],
        bound_by: "",
    },
    Property {
        family: "Chunk only text",
        name: "cut_deterministic / listOf_deterministic / chunkId_is_first_character / read_through_list / cut_bounded / cut_no_mergeable_neighbours / a_kept_list_loses_characters",
        axis: Lean,
        anchor: "crates/database/db/src/chunk/id.rs chunk_doc_id; crates/database/db/src/chunk/rebuild.rs doc_id_of; crates/building-blocks/chunk-split/src/split/mod.rs split; crates/engine/query/src/plan/chunk_parent.rs parent_hashes, chunk_cutter",
        model_ref: "ChunkOnlyText (lake build)",
        tiers: &[Boundary],
        bound_by: "",
    },
];
