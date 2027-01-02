use super::{Axis::*, Property, Tier::*};

/// The crates this family's models cover.
pub(super) const CRATES: &str = "db-index (vector)";

pub(super) const PROPERTIES: &[Property] = &[
    Property {
        family: "DiskANN cluster keys",
        name: "INV_OneRecord / INV_FindsRecord — a node has one record, at the key its code names in either layout, and a search or a merge finds it whatever generation the shared code cache holds",
        axis: Tla,
        anchor: "crates/database/db/src/index/vector/engine/diskann/record.rs locate, record, choose_cluster; crates/database/db/src/index/vector/engine/diskann/graph.rs link; crates/database/db/src/index/vector/engine/diskann/merge.rs consolidate",
        model_ref: "MC_DiskAnnClusterKeys_Green.cfg (GREEN) / MC_DiskAnnClusterKeys_Red_NoFallback.cfg / MC_DiskAnnClusterKeys_Red_NoFallbackLink.cfg / MC_DiskAnnClusterKeys_Red_MoveCluster.cfg (RED)",
        tiers: &[Contract],
        bound_by: "crates/database/db/tests/vector/diskann_clusters.rs a_search_finds_records_whatever_cluster_the_cache_names, a_node_linked_again_keeps_its_cluster, an_index_written_before_clusters_keeps_working, a_reclustered_node_linked_again_has_one_record",
    },
    Property {
        family: "DiskANN cluster keys",
        name: "INV_CacheCommitted — the shared code cache serves a search or a merge only the codes its own snapshot holds: it is matched by epoch, training and graph generation, so a rebuild or a truncate that starts the generations over serves nothing of the build before, and a merge keeps out of it every code it wrote in its own uncommitted transaction",
        axis: Tla,
        anchor: "crates/database/db/src/index/vector/engine/diskann/record.rs cache_for, note_code_written, put_code, delete_code; crates/database/db/src/index/vector/engine/diskann/merge.rs merge, load_codes; crates/database/db/src/index/vector/engine/diskann/cache.rs get_at, contains_at, insert_at, replace_charged; crates/database/db/src/index/vector/engine/diskann/codec.rs Version",
        model_ref: "MC_DiskAnnClusterKeys_Green.cfg (GREEN) / MC_DiskAnnClusterKeys_Red_FillFromTxn.cfg / MC_DiskAnnClusterKeys_Red_ByGeneration.cfg (RED)",
        tiers: &[Contract],
        bound_by: "crates/database/db/tests/vector/diskann_merge_codes.rs a_merge_leaves_the_codes_it_wrote_out_of_the_cache, a_merge_ignores_a_cache_loaded_at_another_generation, a_merge_over_the_shared_cache_writes_what_a_merge_without_it_writes, a_merge_after_a_retrain_ranks_by_no_code_of_the_training_before; tools/integration-test/tests/testo/vector_epoch.rs cache_reads_and_merge_plans_do_not_cross_epochs; crates/database/db/tests/vector/diskann_retrain.rs a_search_after_a_rebuild_takes_nothing_from_the_training_before",
    },
    Property {
        family: "DiskANN cluster keys",
        name: "covers_refl / covers_trans / covers_antisymm / covers_other_training / covers_later_epoch / not_covers_earlier_epoch — a version covers another of a later epoch never, of an earlier one always, and within one epoch only of the same training at that generation or a later one, so codes are not reloaded over newer ones and never serve another training",
        axis: Lean,
        anchor: "crates/database/db/src/index/vector/engine/diskann/codec.rs Version::covers",
        model_ref: "DiskAnnClusterKeys.covers_refl / covers_trans / covers_antisymm / covers_other_training / covers_later_epoch / not_covers_earlier_epoch",
        tiers: &[Contract],
        bound_by: "crates/database/db/tests/vector/diskann_memory_budget.rs a_reload_of_another_training_is_neither_newer_nor_current, a_reload_of_a_later_epoch_takes_over_and_an_earlier_one_waits",
    },
    Property {
        family: "DiskANN cluster keys",
        name: "graph_id_key / graph_cluster_key / decode_encode_code / decode_rejects_impossible_tag / slot_round_trip — record keys and code values decode back to their id and cluster, in either layout, a code value with a tag no founder can have is refused, and no tag is the no-cluster slot marker",
        axis: Lean,
        anchor: "crates/database/db/src/index/vector/engine/diskann/codec.rs graph_key, graph_id, encode_code, decode_code, cluster_tag; crates/database/db/src/index/vector/engine/diskann/cache.rs Codes::insert, Codes::get",
        model_ref: "DiskAnnClusterKeys.graph_id_key / graph_cluster_key / graph_key_injective / decode_encode_code / decode_encode_founder / decode_rejects_impossible_tag / tag_below_bound / tag_ne_none / slot_round_trip",
        tiers: &[Contract],
        bound_by: "crates/database/db/tests/vector/diskann_clusters.rs graph_keys_and_codes_round_trip; crates/database/db/tests/vector/diskann_resident.rs every_loaded_code_reads_back",
    },
];
