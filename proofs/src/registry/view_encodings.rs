use super::{Axis::*, Property, Tier::*};

pub(super) const CRATES: &str = "storage, defra-core, db (#3647)";

pub(super) const PROPERTIES: &[Property] = &[
    Property {
        family: "View encodings (#3647 stage 1)",
        name: "groupingId_eq_iff / groupingId_of_same / groupingId_names_one_group / input_eq_iff / input_eq_iff_rawInput / keyBytes_hashed_length / readInput_rawInput / readTyped_writeAll / red_raw_key_unbounded / red_kind_free_reader_impossible / red_exact_readback_impossible / green_zeros_share_group",
        axis: Lean,
        anchor: "crates/foundation/defra-core/src/view_block/grouping.rs GroupKind/GroupKey/GroupingId::derive; crates/foundation/defra-core/src/view_block/header.rs GroupHeader::grouping_id; crates/engine/storage/src/field_value.rs; crates/engine/storage/src/encoding/",
        model_ref: "ViewGroupingId (lake build)",
        tiers: &[Boundary],
        bound_by: "",
    },
    Property {
        family: "View encodings (#3647 stage 1)",
        name: "read_write / write_norm / encode_key_order / array_json_groupingId_eq_iff / json_groupingId_eq_iff / green_json_one_group / green_json_big_integers_differ / writeBlob_eq_iff / red_unsorted_object_splits / red_uncounted_arrays_collide / red_text_key_joins_arrays / red_stored_blob_splits",
        axis: Lean,
        anchor: "crates/engine/storage/src/field_value.rs encode_field_value; crates/engine/query/src/plan/groupby/node.rs GroupByNode::generate_key; crates/building-blocks/document/src/encoding.rs decode_hex_blob",
        model_ref: "ViewGroupValue (lake build)",
        tiers: &[Boundary],
        bound_by: "",
    },
    Property {
        family: "View encodings (#3647 stage 1)",
        name: "encodeHeader_parents_set / acceptHeader_canonical / acceptHeader_rejects_unsorted / acceptHeader_rejects_repeated / red_sort_only_takes_repeats / accepted_same_content_same_bytes / cid_names_one_header / acceptItem_encodeItem / acceptItem_canonical / acceptItem_rejects_reordered / ofCbor_rejects_non_map_output / green_typed_output_round_trips / red_unsorted_output_taken / writeFloat_keeps / writeFloat_one_form / green_neg_zero_written_as_zero / acceptItem_rejects_unwritten / acceptItem_rejects_neg_zero / red_neg_zero_two_forms",
        axis: Lean,
        anchor: "crates/foundation/defra-core/src/view_block/header.rs GroupHeader::encode/GroupHeader::decode/GroupHeader::accept/sort_parents; crates/foundation/defra-core/src/view_block/item.rs ViewItem::encode/ViewItem::decode/ViewItem::accept; crates/foundation/defra-core/src/view_block/cbor.rs; crates/foundation/defra-core/src/block.rs generate_cid_from_bytes",
        model_ref: "ViewBlockEncoding (lake build)",
        tiers: &[Boundary],
        bound_by: "",
    },
    Property {
        // A received item is checked where it lies, so a small message never
        // costs the memory of what it holds.
        family: "View encodings (#3647 stage 1)",
        name: "readHead_sound / read_sound / read_complete / one_form / count_le_length / float_list_within_cap / red_smaller_cap / red_two_forms: the in-place check of a received output takes exactly the bytes the writer writes, counts no more values than bytes, and its limit on values refuses no list of floats an item can carry",
        axis: Lean,
        anchor: "crates/foundation/defra-core/src/view_block/canonical.rs Reader; crates/foundation/defra-core/src/view_block/item.rs ViewItem::accept; crates/foundation/defra-core/src/view_block/header.rs GroupHeader::accept; crates/foundation/defra-core/src/view_block/output.rs MAX_OUTPUT_VALUES",
        model_ref: "ViewItemCheck (lake build)",
        tiers: &[Boundary],
        bound_by: "",
    },
    Property {
        family: "View encodings (#3647 stage 1)",
        name: "steps_le / within_limit_fits / within_limit_is_accepted / red_one_deeper_does_not_fit / red_no_higher_limit / red_limit_of_128",
        axis: Lean,
        anchor: "crates/foundation/defra-core/src/view_block/output.rs MAX_OUTPUT_DEPTH/check_output_depth/OutputDocument::from_json/OutputDocument::from_entries; crates/foundation/defra-core/src/view_block/item.rs ViewItem::decode",
        model_ref: "ViewOutputDepth (lake build)",
        tiers: &[Boundary],
        bound_by: "",
    },
    Property {
        family: "View encodings (#3647 stage 1)",
        name: "isJson_iff / taken_has_json / takes_what_is_written / red_unchecked_takes_bytes / red_unchecked_takes_link",
        axis: Lean,
        anchor: "crates/foundation/defra-core/src/view_block/output.rs check_json/OutputDocument::from_entries/OutputDocument::to_json/OutputDocument::from_json; crates/foundation/defra-core/src/view_block/item.rs ViewItem::accept",
        model_ref: "ViewOutputJson (lake build)",
        tiers: &[Boundary],
        bound_by: "crates/foundation/defra-core/src/view_block/tests/output.rs refuses_what_json_cannot_carry",
    },
    Property {
        family: "View encodings (#3647 stage 1)",
        name: "keyFits_real / keyFits_sound / keyFits_unknown_kind / admitHeader_iff / admitHeader_writer / red_bytes_check_alone / red_cut_kind_joins_groups",
        axis: Lean,
        anchor: "crates/foundation/defra-core/src/view_block/grouping.rs GroupShape::check; crates/foundation/defra-core/src/view_block/header.rs GroupHeader::admit",
        model_ref: "ViewHeaderKey (lake build)",
        tiers: &[Boundary],
        bound_by: "",
    },
    Property {
        family: "View encodings (#3647 stage 1)",
        name: "readVh_vhKey / readVl_vlKey / family_vl / entity_vl / readVt_marker / vt_range_exact_item / family_vr / collection_prefix_never_meets_view_keys / entity_vh / entity_vs / entity_vt_marker",
        axis: Lean,
        anchor: "crates/engine/storage/src/backends/regolith/families.rs FAMILIES/family_of/entity_len/Part; crates/engine/storage/src/keys/utils/mod.rs encode_uvarint_ascending/read_uvarint/SEPARATOR; crates/engine/storage/src/keys/doc_id_index.rs doc_short_id_len; crates/engine/storage/src/keys/datastore/data_store_key.rs DataStoreKey; crates/engine/storage/src/keys/view/group_head.rs ViewGroupHeadKey::parse; entry_count.rs ViewEntryCountKey::parse; position.rs ViewPositionKey::parse; read.rs view_and_generation/grouping_id; crates/engine/storage/src/keys/view/generation.rs ViewGenerationKey; crates/engine/storage/src/keys/view/staging.rs ViewStagingKey::parse, ViewStagingKey::is_marker",
        model_ref: "ViewStateKeys (lake build)",
        tiers: &[Boundary],
        bound_by: "",
    },
    Property {
        family: "View encodings (#3647 stage 1)",
        name: "decode_encode / encode_injective / state_byte_known / index_fits / red_no_state_byte",
        axis: Lean,
        anchor: "crates/database/views/src/sync/staging.rs Marker::encode, Marker::decode, read_text; crates/foundation/defra-core/src/view_block/header.rs GroupHeader::admit, GroupHeader::MAX_OUTPUTS",
        model_ref: "ViewStagingMarker (lake build)",
        tiers: &[Boundary],
        bound_by: "crates/foundation/defra-core/src/view_block/tests/header.rs a_header_naming_more_outputs_than_indexes_is_refused",
    },
];
