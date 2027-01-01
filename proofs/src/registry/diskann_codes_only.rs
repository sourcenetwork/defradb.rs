use super::{Axis::*, Property, Tier::*};

/// The crates this family's models cover.
pub(super) const CRATES: &str = "db-index (vector)";

pub(super) const PROPERTIES: &[Property] = &[Property {
    family: "DiskANN codes-only nodes",
    name: "reconstructed_equals_kept / training_drop_preserves_reads / reconstructed_vector_is_prepared / updated_document_ranks_by_the_new_vector / cleared_document_is_a_tombstone / kept_copy_ignores_the_document / fill_keeps_a_stored_copy / fill_leaves_a_tombstone / fill_idempotent — a trained node with no copy of its vector is rebuilt from its document as exactly the vector the index would have kept, stripping the copy at training changes no read, a cleared or deleted document reads as a tombstone, and a collection that may not drop vectors reads its kept copy rather than the document",
    axis: Lean,
    anchor: "crates/database/db/src/index/vector/store/kv.rs get_node, document_vector, scan_records; crates/database/db/src/index/vector/documents.rs VectorField::decode, prepare; crates/database/db/src/index/vector/engine/diskann/build.rs train_and_build; crates/database/db/src/index/vector/engine/diskann/mod.rs insert_prepared",
    model_ref: "DiskAnnCodesOnly.reconstructed_equals_kept / training_drop_preserves_reads / reconstructed_vector_is_prepared / updated_document_ranks_by_the_new_vector / cleared_document_is_a_tombstone / kept_copy_ignores_the_document / fill_keeps_a_stored_copy / fill_leaves_a_tombstone / fill_idempotent / rebuilds_from_the_document",
    tiers: &[Contract],
    bound_by: "crates/database/db/tests/vector/vector_field_reads.rs a_node_with_no_vector_is_read_from_its_document_whatever_the_store_may_write; crates/database/db/tests/vector/vector_index_bytes.rs autocommit_writes_before_and_after_training_hold_no_vector, autocommit_creates_after_a_bulk_load_hold_no_vector; tools/integration-test/tests/testo/vector_codes_only.rs a_deleted_or_updated_document_is_ranked_by_what_its_document_says, a_trained_diskann_index_holds_no_vector_in_its_nodes, a_collection_with_a_lens_in_its_history_keeps_its_vectors_in_its_nodes",
}];
