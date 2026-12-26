use super::{Axis::*, Property, Tier::*};

/// The crates this family's models cover.
pub(super) const CRATES: &str = "db, storage";

pub(super) const PROPERTIES: &[Property] = &[
    Property {
        family: "Collection truncate",
        name: "INV_NoRemovalWithoutPermission / INV_NoRemovalFromChunks / INV_FilteredOnBranchableAllowed / INV_FilteredKeepsBranchableHistory / INV_HistoryGoesWithItsDocument / INV_FilteredRemovesOnlyCommittedMatches / INV_FilteredRemovesOnlyCurrentMatches / INV_RetryExhaustionKeepsProgress / INV_MetadataExhaustionRefused / INV_BadFilterRemovesNothing / INV_UnfilteredRemovesAll / INV_UnfilteredEmptiesView / INV_UnfilteredClearsSearchRecords",
        axis: Tla,
        anchor: "crates/database/db/src/collection/ops/truncate/mod.rs DB::truncate_collection_as_checked, DB::truncate_parsed_as, DB::truncate_target, conditions, DB::truncate; crates/database/db/src/collection/ops/truncate/all.rs DB::truncate_all, DB::truncate_documents, DB::truncate_collection_metadata, DB::truncate_metadata_in; crates/database/db/src/collection/ops/truncate/deferred.rs DB::truncate_deferred_indexes; crates/database/db/src/collection/ops/truncate/filtered.rs DB::truncate_matching, matching_doc_ids_in_attempt; crates/database/db/src/collection/ops/purge.rs DB::purge_rows; crates/database/db/src/chunk/user_writes.rs ensure_admin_changeable; crates/database/db/src/merge/se/serve.rs store_artifacts, build_reply",
        model_ref: "MC_Truncate_{Green,Red_*}.cfg",
        tiers: &[Boundary],
        bound_by: "",
    },
    Property {
        // Truncating a collection while an index is created or its build
        // fails: the cleanup reads the definition in its own transaction,
        // after the chunks, and deletes every declared ordered index's own
        // prefix, so no entry outlives the documents it named and no other
        // collection's keys go with them. The prefix deletes are one
        // validated scan, so a key a writer lands behind the sweep reruns it
        // rather than surviving it.
        family: "Collection truncate",
        name: "INV_NoEntryForTruncatedDoc / INV_OtherCollectionIntact / INV_NoLateEntryAfterSweep / LIVE_TruncateFinishes",
        axis: Tla,
        anchor: "crates/database/db/src/collection/ops/truncate/all.rs DB::truncate_all, DB::truncate_metadata_in; crates/database/db/src/collection/ops/mod.rs delete_prefix; crates/database/db/src/definition/loader.rs get_collections_by_collection_id; crates/database/db/src/index/create.rs DB::stage_index_definition; crates/database/db/src/index/backfill.rs BackfillPage::index, DB::record_backfill_failure",
        model_ref: "MC_TruncateIndexCleanup_{Green,Red_*}.cfg",
        tiers: &[Boundary],
        bound_by: "crates/database/db/tests/collection/truncate.rs an_index_entry_written_during_the_sweep_is_deleted_too",
    },
    Property {
        family: "Collection truncate",
        name: "INV_NoDeferredWorkForTruncatedDoc / INV_DeferredSurvivorIntact / LIVE_TruncateFinishes",
        axis: Tla,
        anchor: "crates/database/db/src/collection/ops/truncate/deferred.rs DB::truncate_deferred_indexes, DeferredPage::run; crates/database/db/src/index/deferred/cleanup.rs remove_page, log_page",
        model_ref: "MC_TruncateIndexCleanup_{Green,Red_DropSurvivor,Red_LeaveStale,Red_NoResume,Red_StopOnNoRemoval}.cfg",
        tiers: &[Boundary],
        bound_by: "crates/database/db/src/index/deferred/lifecycle_tests.rs cleanup_keeps_a_surviving_documents_deferred_work",
    },
    Property {
        family: "Collection truncate",
        name: "INV_DrainOnlyPlanned / INV_ShortSkippedDrainIsNoOp",
        axis: Tla,
        anchor: "crates/database/db/src/index/deferred/cleanup.rs log_page; crates/database/db/src/index/deferred/drain.rs plan, Plan::runs, Plan::only_renumbers, apply; crates/database/db/src/index/deferred/kind.rs DeferredIndex",
        model_ref: "MC_TruncateIndexCleanup_{Green,Red_DenseRuns,Red_DenseCount}.cfg",
        tiers: &[Boundary],
        bound_by: "crates/database/db/src/index/deferred/lifecycle_tests.rs cleanup_keeps_a_surviving_documents_deferred_work",
    },
    Property {
        family: "Collection truncate",
        name: "INV_EmptyCorpus",
        axis: Tla,
        anchor: "crates/database/db/src/collection/ops/truncate/all.rs DB::truncate_metadata_in; crates/engine/storage/src/index/fulltext.rs FullTextIndex::prefix_for",
        model_ref: "MC_TruncateIndexCleanup_{Green,Red_OmitCorpus}.cfg",
        tiers: &[Boundary],
        bound_by: "tools/integration-test/tests/testo/truncate_deferred_indexes.rs full_truncate_resets_fulltext_and_vector_search",
    },
    Property {
        family: "Collection truncate",
        name: "INV_EmptyVectorEpoch / INV_SurvivorVectorEpoch",
        axis: Tla,
        anchor: "crates/database/db/src/collection/ops/truncate/all.rs DB::truncate_metadata_in; crates/database/db/src/collection/ops/truncate/deferred.rs VectorEpochStartPage::run; crates/database/db/src/index/vector/epoch_cleanup.rs begin, cleanup; crates/database/db/src/index/vector/store/kv.rs KvNodeStore::remove_page",
        model_ref: "MC_TruncateIndexCleanup_{Green,Red_OmitVectorEpoch,Red_RetireSurvivor}.cfg",
        tiers: &[Boundary],
        bound_by: "crates/database/db/tests/collection/truncate.rs truncate_clears_fulltext_and_vector_index_families",
    },
    Property {
        family: "Collection truncate",
        name: "IndexMaintenance.Truncate.mem_clearCorpus / mem_clearEpoch — a search sweep removes only keys of the targeted corpus or vector epoch",
        axis: Lean,
        anchor: "crates/database/db/src/collection/ops/truncate/all.rs DB::truncate_metadata_in; crates/engine/storage/src/index/fulltext.rs FullTextIndex::prefix_for; crates/database/db/src/index/vector/store/kv.rs KvNodeStore::clear",
        model_ref: "IndexMaintenance (lake build)",
        tiers: &[Boundary],
        bound_by: "crates/database/db/tests/collection/truncate.rs truncate_clears_fulltext_and_vector_index_families",
    },
    Property {
        // An unfiltered truncate while clients update the collection: every
        // document is marked deleted in transactions of their own before any
        // chunk is purged, and writers read the marker validated, so no
        // update refuses a truncate transaction and it never runs out of
        // retries.
        family: "Collection truncate",
        name: "INV_FirstAttemptCommits / INV_NeverExhausted / INV_NoWriteAfterMark / INV_DoneRemovesAll",
        axis: Tla,
        anchor: "crates/database/db/src/collection/ops/truncate/all.rs DB::truncate_documents, DB::mark_chunk_deleted, DB::truncate_chunk_in; crates/database/db/src/collection/index.rs Collection::set_deletion_marker; crates/database/db/src/collection/crud.rs Collection::fields_at; crates/database/db/src/write/autocommit/update.rs run_update_attempt; crates/database/db/src/block/cleanup.rs delete_owned_dag_for_owners",
        model_ref: "MC_TruncateUnderWriters_{Green,Red_*}.cfg",
        tiers: &[Boundary],
        bound_by: "",
    },
    Property {
        // The key prefix the truncate deletes per index covers exactly that
        // index's entries: never another index's, and never a key of a
        // `/tag/name/` family, whatever the short ID. The collection-wide
        // prefix it replaced covered every document for short ID 100.
        family: "Collection truncate",
        name: "IndexPrefix.index_prefix_takes_its_entries / index_prefix_only_its_index / index_prefix_misses_family / old_prefix_of_100_covers_documents / old_prefix_of_118_covers_versions",
        axis: Lean,
        anchor: "crates/engine/storage/src/keys/utils/mod.rs encode_uvarint_ascending; crates/engine/storage/src/keys/datastore/index_key.rs IndexDataStoreKey::index_prefix; crates/engine/storage/src/keys/document.rs doc_key, deleted_doc_key; crates/database/db/src/collection/ops/truncate/all.rs DB::truncate_metadata_in",
        model_ref: "IndexPrefix (lake build)",
        tiers: &[Boundary],
        bound_by: "",
    },
    Property {
        // An unfiltered truncate deletes its collection's whole `/se/`
        // prefix: no search record of it survives, held or received, and no
        // other collection's record goes with it.
        family: "Collection truncate",
        name: "SeTruncatePrefix.none_left / others_kept / held_only_misses_received",
        axis: Lean,
        anchor: "crates/database/db/src/collection/ops/truncate/all.rs DB::truncate_metadata_in; crates/database/db/src/merge/se/serve.rs store_artifacts",
        model_ref: "SeTruncatePrefix (lake build)",
        tiers: &[Boundary],
        bound_by: "",
    },
];
