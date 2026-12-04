use super::{Axis::*, Property, Tier::*};

/// The crates this family's models cover.
pub(super) const CRATES: &str = "db, query, storage";

pub(super) const PROPERTIES: &[Property] = &[
    Property {
        family: "DocID bitmap",
        name: "INV_NoLostMark / INV_CountLive / INV_DeleteWins — concurrent bitmap marks merge without loss, and live count is present minus deleted",
        axis: Tla,
        anchor: "crates/engine/storage/src/backends/regolith/merge/docid_bitmap.rs full, fold, live_documents, mark_live, mark_deleted; crates/database/db/src/docid/bitmap.rs add, remove, live_count",
        model_ref: "MC_DocIDBitmap_{Green,Red_WholeWrite,Red_CountPresent}.cfg",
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
