use super::{Axis::*, Property, Tier::*};

/// The crates this family's models cover.
pub(super) const CRATES: &str = "db, storage";

pub(super) const PROPERTIES: &[Property] = &[
    Property {
        family: "Purge by DocID",
        name: "INV_ResyncHit / INV_NoStaleHit",
        axis: Tla,
        anchor: "crates/database/db/src/database/mod.rs DB::advance_on_commit, DB::invalidate_merged_composites_on_commit, DB::invalidate_merged_collections_on_commit; crates/database/db/src/merge/merge_handler/mod.rs DbMergeHandler::record_merged_composites, DbMergeHandler::record_merged_collections, record_merged; crates/database/db/src/merge/merge_handler/composite.rs DbMergeHandler::has_merged_composite; crates/database/db/src/merge/merge_handler/collection.rs DbMergeHandler::has_merged_collection",
        model_ref: "MC_MergedCompositeGeneration_{Green,Red_Late,Red_Early,Red_EntryOnly}.cfg",
        tiers: &[Boundary],
        bound_by: "crates/database/db/tests/merge/collection_history_control.rs late_merge_cannot_displace_a_resynced_composite, invalidation_commit_waits_for_its_ordered_generation_bump; crates/database/db/tests/merge/collection_block_links.rs a_truncated_collections_block_merges_again",
    },
    Property {
        family: "Purge by DocID",
        name: "CorpusExact / PostingsExact / Purged",
        axis: Tla,
        anchor: "crates/database/db/src/collection/ops/purge.rs DB::purge_rows; crates/database/db/src/collection/index.rs Collection::delete_with_indexes_checked, Collection::set_deletion_marker, Collection::legacy_cleanup_pending; crates/database/db/src/merge/merge_handler/composite_persist.rs DbMergeHandler::handle_deletion; crates/engine/storage/src/index/fulltext.rs FullTextIndex::delete",
        model_ref: "MC_PurgeFulltext_{Green,Red_Deleted,Red_Live,Red_Keep,Red_Hidden,Red_Overwrite,Red_Forget,Red_LegacySkip,Red_LegacyRepeat}.cfg",
        tiers: &[Boundary],
        bound_by: "tools/integration-test/tests/testo/mutation/purge.rs purging_a_deleted_document_preserves_the_survivors_score",
    },
    Property {
        family: "Purge by DocID",
        name: "purge_live / purge_deleted / purge_marked / purge_legacy / purge_again / double_removal",
        axis: Lean,
        anchor: "crates/database/db/src/collection/ops/purge.rs DB::purge_rows; crates/database/db/src/collection/index.rs Collection::set_deletion_marker, Collection::legacy_cleanup_pending; crates/engine/storage/src/index/fulltext.rs FullTextIndex::delete",
        model_ref: "PurgeFulltext (lake build)",
        tiers: &[Boundary],
        bound_by: "crates/database/db/tests/collection/purge.rs purge_after_interrupted_truncate_removes_only_outstanding_entries",
    },
    Property {
        // Purging documents by DocID: values, index entries, the primary
        // key, heads and DocID aliases go in one transact attempt; outside a
        // branchable collection every block only the purged documents own
        // goes too, decided by a validated owner scan; in a branchable
        // collection the history stays and no owner edge names a purged
        // document; the count is the distinct stored documents, taken at
        // commit; a sync re-storing a walked block re-runs the attempt; after
        // the purge commits, advancing the document generation makes a
        // previously merged composite current again when its history is
        // synced from a peer.
        family: "Purge by DocID",
        name: "INV_OthersIntact / INV_CollectionIntact / INV_Gone / INV_NoStaleOwner / INV_Pruned / INV_Count / INV_Resyncable / PROP_Commits",
        axis: Tla,
        anchor: "crates/database/db/src/collection/ops/purge.rs DB::purge_by_doc_ids_as, DB::purge_documents; crates/database/db/src/txn/attempt.rs DB::transact_db; crates/database/db/src/collection/ops/truncate/filtered.rs DB::truncate_filtered_chunk; crates/database/db/src/collection/ops/truncate/all.rs DB::truncate_chunk_in, DB::truncate_metadata_in; crates/database/db/src/txn/registry/purge.rs DbTransactionRegistry::purge_by_doc_ids_as; crates/database/db/src/block/cleanup.rs delete_owned_dag_for_owners, drop_dag_owners; crates/database/db/src/docid/map.rs block_has_owners; crates/database/db/src/database/mod.rs DB::merged_composite_generation, DB::invalidate_merged_composites_on_commit; crates/database/db/src/merge/merge_handler/composite.rs DbMergeHandler::has_merged_composite; crates/database/db/src/merge/merge_handler/mod.rs DbMergeHandler::record_merged_composites, MergedCids",
        model_ref: "MC_Purge_{Green_Prune,Green_Branchable,Red_Blind,Red_PruneBranchable,Red_KeepEdges,Red_KeepIndex,Red_CountRequests,Red_CountAttempt,Red_Fail,Red_PlainScan,Red_StaleCache}.cfg",
        tiers: &[Boundary],
        bound_by: "",
    },
    Property {
        // A merged-composite cache entry records the document generation in
        // which its merge began. After purge or truncate advances that
        // generation, the old entry no longer counts as current, while an
        // entry recorded at the current generation still does.
        family: "Purge by DocID",
        name: "MergedCompositeGeneration.recorded_at_current_is_merged / late_record_preserves_hit / older_generation_is_stale / stale_entry_does_not_count / unrelated_entry_survives",
        axis: Lean,
        anchor: "crates/database/db/src/database/mod.rs DB::merged_composite_generation, DB::invalidate_merged_composites_on_commit; crates/database/db/src/merge/merge_handler/composite.rs DbMergeHandler::has_merged_composite; crates/database/db/src/merge/merge_handler/mod.rs DbMergeHandler::record_merged_composites, MergedCids",
        model_ref: "MergedCompositeGeneration (lake build)",
        tiers: &[Boundary],
        bound_by: "",
    },
    Property {
        // A purge or truncate deletes the field registers merges kept for a
        // document, and only that document's, so a history offered again
        // decides the value.
        family: "Purge by DocID",
        name: "PurgedRegister.resync_after_delete_takes_the_offer / surviving_register_wins / own_registers_are_covered / other_documents_are_untouched",
        axis: Lean,
        anchor: "crates/engine/storage/src/keys/crdt.rs CRDTValueKey::document_prefix, CRDTValueKey::version_prefix; crates/database/db/src/collection/ops/mod.rs delete_registers, register_versions; crates/database/db/src/collection/ops/purge.rs DB::purge_rows; crates/database/db/src/collection/ops/truncate/all.rs DB::truncate_chunk_in, DB::truncate_metadata_in",
        model_ref: "PurgedRegister (lake build)",
        tiers: &[Boundary],
        bound_by: "crates/database/db/tests/merge/purged_again.rs a_purged_documents_stale_register_does_not_win_the_resync, a_truncated_documents_stale_register_does_not_win_the_resync",
    },
];
