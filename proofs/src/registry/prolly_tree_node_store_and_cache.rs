use super::{Axis::*, Property, Tier::*};

/// The crates this family's models cover.
pub(super) const CRATES: &str = "prolly, storage";

pub(super) const PROPERTIES: &[Property] = &[
    Property {
        // Node contents are not modelled: a node is named by its hash, so a
        // cached or pending copy is never stale. One worker owns the store,
        // so its steps never overlap; a publication it took stays out while
        // it puts and reads, and its commit drops only the nodes it carried.
        // The Rust cache's CLOCK victim choice is one of the model's "any
        // part that fits".
        family: "Prolly tree node store and cache",
        name: "GetFinds / CacheBounded / HugeEvictsNothing / PublishedStored / BuildWhole: a pending node is readable, the cache stays under its byte budget, a node over budget evicts nothing, a published root names only stored nodes, and a build whose put failed never returns a tree",
        axis: Tla,
        anchor: "crates/foundation/prolly/src/cache.rs Cached::get, Cached::insert; crates/foundation/prolly/src/tree.rs collapse; crates/engine/storage/src/stores/prolly_nodes.rs ProllyNodes::get, ProllyNodes::put, ProllyNodes::publish, ProllyNodes::publication, ProllyNodes::published; crates/engine/storage/src/stores/prolly_nodes/publish.rs Publication::stage; crates/foundation/prolly/src/build.rs Builder::push, Builder::finish",
        model_ref: "MC_ProllyNodeCache_Green.cfg (GREEN) / MC_ProllyNodeCache_{Red_SkipPending,Red_NoEvict,Red_CacheHuge,Red_DropOnFail,Red_RootWithoutNodes,Red_FinishAfterFail,Red_DropLater,Red_NoRestamp}.cfg (RED)",
        tiers: &[Boundary],
        bound_by: "crates/engine/storage/src/stores/prolly_nodes_publish_tests/in_txn.rs a_node_put_after_the_publication_was_taken_stays_pending",
    },
    Property {
        // Publications of one handle are numbered by the put generation they
        // were taken at, and the number is stored with the root list in the
        // commit that writes it. Roots are names here; what a publication
        // writes is the other models' business. A publication from another
        // handle or a restarted owner replaces the list, as documented, and
        // is not modelled.
        family: "Prolly tree node store and cache",
        name: "ListIsNewest / NewestRootsListed: overlapping publications commit in any order, and the stored root list is always the newest committed publication's",
        axis: Tla,
        anchor: "crates/engine/storage/src/stores/prolly_nodes.rs ProllyNodes::publication; crates/engine/storage/src/stores/prolly_nodes/publish.rs Publication::stage, Publication::refuse_stale",
        model_ref: "MC_ProllyPublicationOrder_Green.cfg (GREEN) / MC_ProllyPublicationOrder_Red_NoStaleCheck.cfg (RED)",
        tiers: &[Boundary],
        bound_by: "crates/engine/storage/src/stores/prolly_nodes_publish_tests/in_txn.rs a_publication_taken_before_a_committed_one_cannot_put_its_roots_back, overlapping_publications_commit_in_the_order_they_were_taken, a_publication_taken_before_a_removal_cannot_bring_the_roots_back",
    },
    Property {
        // The order is two fixed-width big-endian numbers; the proof's bytes
        // are a list of naturals, and `Publication::stage` writes it with
        // `to_be_bytes`. The ordering over time is the TLA row above.
        family: "Prolly tree node store and cache",
        name: "decode_encode / encode_injective / decode_refuses_other_length / decode_refuses_short_and_long / other_handle_never_stale / same_handle_stale_iff: the order stored beside a tree's roots reads back as written, only 24 bytes are an order, and a publication is stale only against its own handle's later generation",
        axis: Lean,
        anchor: "crates/engine/storage/src/stores/prolly_nodes/publish.rs Publication::stage, Publication::refuse_stale",
        model_ref: "PublicationOrder (lake build)",
        tiers: &[Boundary],
        bound_by: "crates/engine/storage/src/stores/prolly_nodes_publish_tests/in_txn.rs a_stored_order_of_another_length_fails_the_publication, a_publication_of_another_handle_or_a_restart_replaces_the_list",
    },
    Property {
        // A sweep marks once from a snapshot, outside any transaction, and
        // keeps those marks across its pages; before each page it marks what
        // newer roots add from a fresh snapshot. A sweep's candidates are one
        // bounded page. A page whose keys are all marked deletes nothing and
        // opens no transaction (`Skip`). Otherwise one delete transaction
        // reads the live roots itself, validated, marks only what roots its
        // marks lack add, so a root published before its commit re-runs a
        // page that stages deletes, while a page that deletes nothing commits
        // at its snapshot. Marks that outgrew their bound are replaced by a
        // fresh mark. A tree edit's nodes wait in
        // memory and commit in the transaction that publishes their root,
        // its own or a caller's. The writer stages unproven nodes it read
        // from its snapshot, and aborts if a descendant's bytes are missing.
        // Each tree publishes under its own roots key; the delete reads
        // every tree's key in one validated prefix scan.
        family: "Prolly tree node store and cache",
        name: "SweepKeepsLiveRoots: a page sweep racing a root's publication never deletes a node the live root names",
        axis: Tla,
        anchor: "crates/engine/storage/src/stores/prolly_nodes/reclaim.rs ProllyNodes::mark, ProllyNodes::reclaim, Marks::catch_up, Marks::is_full, ReclaimNodes::run, mark_from; crates/engine/storage/src/stores/prolly_nodes.rs node_keys, read_roots, all_roots, ProllyNodes::put, ProllyNodes::publish, ProllyNodes::publication, ProllyNodes::published; crates/engine/storage/src/stores/prolly_nodes/publish.rs Publication::stage, Publication::write_reachable, PreviousTree::contains; crates/engine/storage/src/stores/prolly_nodes/schedule.rs run_schedule, reclaim_page; crates/foundation/prolly/src/tree.rs collapse",
        model_ref: "MC_ProllyNodeReclaim_{Green,Green_MissingDescendant}.cfg (GREEN) / MC_ProllyNodeReclaim_{Red_FixedRoots,Red_NoValidation,Red_NoRemark,Red_PutAlone,Red_DeleteMarked,Red_TrustStored,Red_NoRestageStored,Red_IgnoreMissingDescendant,Red_SkipUnmarked}.cfg (RED)",
        tiers: &[Boundary],
        bound_by: "crates/engine/storage/src/stores/prolly_nodes_tests/marks.rs a_root_published_while_a_page_is_swept_keeps_the_old_nodes_it_names, a_root_published_after_the_mark_keeps_the_nodes_it_adds, marks_that_outgrow_their_bound_are_marked_again; crates/engine/storage/src/stores/prolly_nodes_tests/delete_batches.rs a_page_whose_nodes_are_all_marked_runs_no_transaction; crates/engine/storage/src/stores/prolly_nodes_publish_tests.rs a_sweep_keeps_every_trees_roots_until_a_tree_is_emptied, the_scheduler_reclaims_old_nodes_and_keeps_the_live_root; crates/engine/storage/src/stores/prolly_nodes_publish_tests/schedule.rs the_scheduler_marks_again_for_each_sweep, a_failed_page_keeps_the_sweeps_marks; crates/engine/storage/src/stores/prolly_nodes_publish_tests/in_txn.rs a_publication_staged_in_a_callers_transaction_commits_with_its_writes; crates/engine/storage/src/stores/prolly_nodes_publish_tests/reuse.rs publication_rewrites_a_stored_subtree_outside_the_live_roots, publication_refuses_a_stored_subtree_with_a_missing_descendant",
    },
    Property {
        // The data rule the delete applies: a node is deleted exactly when
        // it is on the page and the live marks do not name it, so a marked
        // node never is.
        family: "Prolly tree node store and cache",
        name: "reclaimDeletesOnlyUnmarked / reclaimKeepsMarked",
        axis: Lean,
        anchor: "crates/engine/storage/src/stores/prolly_nodes/reclaim.rs ReclaimNodes::run, mark_from",
        model_ref: "ProllyTree (lake build)",
        tiers: &[Boundary],
        bound_by: "",
    },
    Property {
        // A sweep's marks are closed under children, so a walk from newer
        // roots that stops at marked nodes finds everything else they reach;
        // the page keeps what the marks or the walk hold, and the marks with
        // the walk's finds stay closed for the next page.
        family: "Prolly tree node store and cache",
        name: "snapshotMarksClosed / remarkCoversLive / pageKeepsLive / extendedMarksClosed",
        axis: Lean,
        anchor: "crates/engine/storage/src/stores/prolly_nodes/reclaim.rs ProllyNodes::mark, Marks::catch_up, ReclaimNodes::run, mark_from",
        model_ref: "ProllyTree (lake build)",
        tiers: &[Boundary],
        bound_by: "crates/engine/storage/src/stores/prolly_nodes_tests/marks.rs a_root_published_after_the_mark_keeps_the_nodes_it_adds",
    },
    Property {
        family: "Prolly tree node store and cache",
        name: "reuseOnPathIsLive",
        axis: Lean,
        anchor: "crates/engine/storage/src/stores/prolly_nodes/publish.rs PreviousTree::contains",
        model_ref: "ProllyTree (lake build)",
        tiers: &[Boundary],
        bound_by: "",
    },
];
