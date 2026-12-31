use super::{Axis::*, Property, Tier::*};

/// The crates this family's models cover.
pub(super) const CRATES: &str = "db-index (vector)";

pub(super) const PROPERTIES: &[Property] = &[
    Property {
        family: "DiskANN untrained live count",
        name: "INV_CounterMatchesLive — a stored untrained live count equals the live node count through concurrent inserts, replacements, deletes, legacy scan initialization and clear seeding",
        axis: Tla,
        anchor: "crates/database/db/src/index/vector/engine/diskann/mod.rs change_untrained_live, initialize_untrained_live, insert_prepared, delete, should_build, should_build_inline; crates/database/db/src/index/vector/engine/diskann/build.rs live_count_at_least, scanned_live_count_at_least; crates/database/db/src/index/vector/index.rs seed_untrained_live, seed_untrained_live_from_nodes; crates/database/db/src/index/vector/store/kv.rs add_aux_counter, remove_page, count_live_nodes_validated; crates/database/db/src/definition/migration/reindex/page.rs clear; crates/database/db/src/collection/ops/truncate/all.rs truncate_metadata_in; crates/database/db/src/definition/migration/shortid.rs rebuild_indexes; crates/database/db/src/definition/patch/embedding_switch.rs prepare_chunk_embedding_switch; crates/database/db/src/index/manager/mod.rs create_index_of_kind_as",
        model_ref: "MC_DiskAnnUntrainedLive_Green.cfg / MC_DiskAnnUntrainedLive_Green_Legacy.cfg (GREEN) / MC_DiskAnnUntrainedLive_Red_ReplaceIncrements.cfg / MC_DiskAnnUntrainedLive_Red_InitDoubleCounts.cfg / MC_DiskAnnUntrainedLive_Red_UntrackedNode.cfg / MC_DiskAnnUntrainedLive_Red_BlindZeroSeed.cfg / MC_DiskAnnUntrainedLive_Red_StaleCountTrainsEarly.cfg / MC_DiskAnnUntrainedLive_Red_UnvalidatedSeedScan.cfg (RED)",
        tiers: &[Contract],
        bound_by: "crates/database/db/tests/vector/diskann_engine.rs seeded_kv_index_lets_concurrent_first_inserts_both_commit, seeded_kv_insert_and_delete_commute, legacy_kv_initializers_conflict_and_discard_leaves_count, legacy_kv_delete_and_replacement_initialize_the_count, a_freshly_created_diskann_index_lets_concurrent_documents_commit, a_paged_clear_does_not_make_training_due_below_the_threshold, an_untrained_index_checks_the_threshold_without_rescanning, a_store_without_a_live_count_initializes_it_from_its_nodes, a_paged_clear_between_trained_state_and_counter_does_not_retrain_from_leftovers, seeded_kv_same_id_inserts_conflict_and_keep_one_live_vector, seeded_kv_same_id_insert_and_delete_conflict_and_keep_count_correct; crates/database/db/tests/index/manager.rs diskann_index_creation_seeds_its_untrained_live_counter; crates/database/db/tests/collection/truncate.rs truncate_seeds_only_active_diskann_indexes; crates/database/db/tests/index/backfill.rs reindex_clear_seeds_a_diskann_live_counter; crates/database/db/tests/merge/chunk_embedding_switch.rs embedding_switch_seeds_the_new_diskann_index_and_drops_the_retired_one; crates/database/db/tests/definition/patch_txn.rs embedding_switch_txn_seeds_the_new_diskann_counter_before_reindex; crates/database/db/src/definition/migration/shortid.rs rebuild_indexes_seeds_a_clean_diskann_counter; crates/database/db/src/definition/migration/reindex/page.rs reindex_clear_seeds_the_surviving_node_count, reindex_clear_seed_conflicts_with_a_node_restored_after_its_scan, reindex_clear_exact_page_budget_seeds_zero_on_the_next_page",
    },
    Property {
        family: "DiskANN untrained live count",
        name: "encode_untrained_live / decode_untrained_live and signed wrapping counter addition — the big-endian eight-byte encoding round-trips, refuses wrong lengths, decodes the seeded zero, and counter merges commute, associate, and fold onto an absent zero base",
        axis: Lean,
        anchor: "crates/database/db/src/index/vector/engine/diskann/codec.rs UNTRAINED_LIVE, encode_untrained_live, decode_untrained_live; crates/engine/storage/src/backends/regolith/merge/mod.rs counter_i64, add_legacy; crates/building-blocks/crdt/src/field/counter.rs sum, CounterField::merge; crates/database/db/src/index/vector/store/mod.rs add_aux_counter; crates/database/db/src/index/vector/store/kv.rs add_aux_counter",
        model_ref: "DiskAnnUntrainedLive.count_round_trip / signed_count_round_trip / negative_count_never_trains / enough_means_scanned / wrong_length_rejected / seed_is_zero / counter_add_comm / counter_add_assoc / counter_add_zero / counter_absent_base_zero / counter_add_signed_wraps / counter_signed_add_comm / counter_bits_round_trip / counter_add_toNat / wrapSigned64_of_in_range / counter_add_exact / counter_foldl_append / counter_foldl_cons",
        tiers: &[Contract],
        bound_by: "crates/database/db/tests/vector/diskann_engine.rs seeded_kv_index_lets_concurrent_first_inserts_both_commit, seeded_kv_insert_and_delete_commute, legacy_kv_initializers_conflict_and_discard_leaves_count, a_paged_clear_does_not_make_training_due_below_the_threshold",
    },
];
