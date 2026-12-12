use super::{Axis::*, Property, Tier::*};

pub(super) const CRATES: &str = "storage, defra-core, db (#3647)";

pub(super) const PROPERTIES: &[Property] = &[
    Property {
        family: "View encodings (#3647 stage 1)",
        name: "groupingId_injective / readInput_input / input_injective / readTyped_writeAll / red_kind_free_reader_impossible",
        axis: Lean,
        anchor: "crates/engine/storage/src/field_value.rs; crates/engine/storage/src/encoding/; crates/foundation/defra-core/src/block.rs generate_cid_from_bytes",
        model_ref: "ViewGroupingId (lake build)",
        tiers: &[Boundary],
        bound_by: "",
    },
    Property {
        family: "View encodings (#3647 stage 1)",
        name: "encodeHeader_parents_perm / acceptHeader_canonical / acceptHeader_rejects_unsorted / accepted_same_content_same_bytes",
        axis: Lean,
        anchor: "crates/foundation/defra-core/src/block_encode.rs encode; crates/foundation/defra-core/src/block.rs generate_cid_from_bytes",
        model_ref: "ViewBlockEncoding (lake build)",
        tiers: &[Boundary],
        bound_by: "",
    },
    Property {
        family: "View encodings (#3647 stage 1)",
        name: "readVh_vhKey / readVt_marker / vt_range_exact_item / family_vr / collection_prefix_never_meets_view_keys / entity_vh / entity_vs / entity_vt_marker",
        axis: Lean,
        anchor: "crates/engine/storage/src/backends/regolith/families.rs FAMILIES/family_of/entity_len/Part; crates/engine/storage/src/keys/utils/mod.rs encode_uvarint_ascending/read_uvarint/SEPARATOR; crates/engine/storage/src/keys/doc_id_index.rs doc_short_id_len; crates/engine/storage/src/keys/datastore/data_store_key.rs DataStoreKey",
        model_ref: "ViewStateKeys (lake build)",
        tiers: &[Boundary],
        bound_by: "",
    },
];
