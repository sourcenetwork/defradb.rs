use super::{Axis::*, Property, Tier::*};

pub(super) const CRATES: &str = "defra-core, document, crdt, db";

pub(super) const PROPERTIES: &[Property] = &[
    Property {
        family: "JSON nesting depth",
        name: "peak_eq / empty_containers_count / set_fits_iff / edit_boundary / split_object_fits / remaining_siblings_fit: count open ancestors, not siblings; object expansion stays in budget",
        axis: Lean,
        anchor: "crates/foundation/defra-core/src/json_crdt.rs value_depth, array_depth, open_depth, edit_depth; crates/building-blocks/document/src/encoding.rs normal_value_depth; crates/building-blocks/crdt/src/field/json.rs block_ops, deep_set",
        model_ref: "JsonDepth (peak_eq, empty_containers_count, set_fits_iff, edit_boundary, split_object_fits, remaining_siblings_fit; lake build)",
        tiers: &[Contract],
        bound_by: "crates/foundation/defra-core/src/json_crdt_tests.rs a_path_of_the_limit_decodes, a_path_one_past_the_limit_is_refused; crates/building-blocks/document/tests/document_tests.rs test_native_depth_matches_serialized_depth; crates/building-blocks/crdt/tests/json_field.rs local_json_path_expansion_obeys_depth_limit",
    },
    Property {
        family: "JSON nesting depth",
        // Depths and revisions stand for already measured values and committed
        // state. Neither the parser nor the wire or storage format is modeled.
        name: "INV_WholeDepth / INV_PathDepth / INV_EncodeDepth / INV_DecodeDepth / INV_LegacyRead / INV_LegacyRefine / INV_Atomic: exact-boundary admission, no over-limit materialization or blind replacement, and refusal retains the prior value",
        axis: Tla,
        anchor: "crates/building-blocks/document/src/document.rs Document::set, Document::edit; crates/building-blocks/document/src/encoding.rs check_value_depth, check_edit_depths; crates/foundation/defra-core/src/json_crdt.rs MAX_JSON_PATH_DEPTH, encode_ops, encode_write, decode_ops, check_path_depths, Frontier::materialize, Frontier::within_path_limit; crates/building-blocks/crdt/src/field/json.rs JsonField::write_data, JsonField::effect; crates/database/db/src/merge/merge_handler/field_tagged.rs merge_field_tagged",
        model_ref: "MC_JsonDepth_{Green,Red_Whole,Red_Path,Red_Encode,Red_Decode,Red_LegacyRead,Red_LegacyRefine,Red_Publish}.cfg",
        tiers: &[Contract],
        bound_by: "crates/building-blocks/document/tests/document_tests.rs test_set_refuses_a_json_value_past_the_depth_limit; crates/foundation/defra-core/src/json_crdt_tests.rs a_local_write_one_past_the_limit_is_refused; crates/building-blocks/crdt/tests/json_field.rs a_json_block_path_depth_boundary, local_json_path_expansion_obeys_depth_limit, legacy_deep_json_frontier_is_preserved_but_not_materialized; crates/database/db/tests/merge/json_merge.rs overdeep_json_field_block_is_terminal_and_leaves_document_unchanged",
    },
];
