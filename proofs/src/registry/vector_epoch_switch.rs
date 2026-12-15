use super::{Axis::*, Property, Tier::*};

pub(super) const CRATES: &str = "db, storage";

pub(super) const PROPERTIES: &[Property] = &[Property {
    family: "Vector epoch switch",
    name: "INV_Isolated / INV_KeepLive / INV_RetiredOnly / INV_NewWriteLive / INV_Published / INV_DoneClean — a truncate publishes a fresh live epoch atomically, cleans only the retired graph, preserves later writes, and resumes to completion",
    axis: Tla,
    anchor: "crates/database/db/src/index/vector/index.rs VectorIndex::begin_epoch_cleanup, VectorIndex::cleanup_page, VectorIndex::save; crates/database/db/src/collection/ops/truncate/deferred.rs DB::truncate_deferred_indexes, VectorEpochStartPage; crates/database/db/src/index/vector/epoch_cleanup.rs begin, cleanup, CleanupPage",
    model_ref: "MC_VectorEpochSwitch_Green.cfg / MC_VectorEpochSwitch_Red_{SplitSwitch,ClearLive,WriteRetired}.cfg",
    tiers: &[Contract, Boundary],
    bound_by: "crates/database/db/tests/vector/vector_collection_index.rs epoch_cleanup_is_bounded_resumes_and_preserves_new_writes, a_discarded_epoch_switch_leaves_the_live_graph_in_place; crates/database/db/tests/index/deferred_vector.rs truncating_a_collection_retires_the_vector_epoch_and_keeps_later_writes",
}];
