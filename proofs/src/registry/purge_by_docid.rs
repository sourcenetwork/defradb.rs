use super::{Axis::*, Property, Tier::*};

/// The crates this family's models cover.
pub(super) const CRATES: &str = "db";

pub(super) const PROPERTIES: &[Property] = &[
    Property {
        family: "Purge by DocID",
        name: "INV_ResyncHit",
        axis: Tla,
        anchor: "crates/database/db/src/merge/merge_handler/mod.rs DbMergeHandler::record_merged_composites; crates/database/db/src/merge/merge_handler/composite.rs DbMergeHandler::has_merged_composite",
        model_ref: "MC_MergedCompositeGeneration_{Green,Red_Late}.cfg",
        tiers: &[Boundary],
        bound_by: "crates/database/db/tests/merge/collection_history_control.rs late_merge_cannot_displace_a_resynced_composite",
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
        anchor: "crates/database/db/src/collection/ops/purge.rs DB::purge_by_doc_ids_as, DB::purge_documents; crates/database/db/src/txn/attempt.rs DB::transact_db; crates/database/db/src/collection/ops/truncate/filtered.rs DB::truncate_filtered_chunk; crates/database/db/src/collection/ops/truncate/all.rs DB::truncate_chunk_in, DB::truncate_metadata_in; crates/database/db/src/txn/registry/purge.rs DbTransactionRegistry::purge_by_doc_ids_as; crates/database/db/src/block/cleanup.rs delete_owned_dag_for_owners, drop_dag_owners; crates/database/db/src/docid/map.rs block_has_owners; crates/database/db/src/database/mod.rs DB::merged_composite_generation, DB::invalidate_merged_composites_on_commit; crates/database/db/src/merge/merge_handler/composite.rs DbMergeHandler::has_merged_composite; crates/database/db/src/merge/merge_handler/mod.rs DbMergeHandler::record_merged_composites, MergedComposites",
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
        anchor: "crates/database/db/src/database/mod.rs DB::merged_composite_generation, DB::invalidate_merged_composites_on_commit; crates/database/db/src/merge/merge_handler/composite.rs DbMergeHandler::has_merged_composite; crates/database/db/src/merge/merge_handler/mod.rs DbMergeHandler::record_merged_composites, MergedComposites",
        model_ref: "MergedCompositeGeneration (lake build)",
        tiers: &[Boundary],
        bound_by: "",
    },
];
