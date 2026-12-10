use super::{Axis::*, Property, Tier::*};

/// The crates this family's models cover.
pub(super) const CRATES: &str = "prolly, storage";

pub(super) const PROPERTIES: &[Property] = &[
    Property {
        // Node contents are not modelled: a node is named by its hash, so a
        // cached or pending copy is never stale. One worker owns the store,
        // so a publish and a read never overlap. The Rust cache's CLOCK victim
        // choice is one of the model's "any part that fits".
        family: "Prolly tree node store and cache",
        name: "GetFinds / CacheBounded / HugeEvictsNothing / PublishedStored / BuildWhole: a pending node is readable, the cache stays under its byte budget, a node over budget evicts nothing, a published root names only stored nodes, and a build whose put failed never returns a tree",
        axis: Tla,
        anchor: "crates/foundation/prolly/src/cache.rs Cached::get, Cached::insert; crates/foundation/prolly/src/tree.rs collapse; crates/engine/storage/src/stores/prolly_nodes.rs ProllyNodes::get, ProllyNodes::put, ProllyNodes::publish; crates/engine/storage/src/stores/prolly_nodes/publish.rs PublishNodes::run; crates/foundation/prolly/src/build.rs Builder::push, Builder::finish",
        model_ref: "MC_ProllyNodeCache_Green.cfg (GREEN) / MC_ProllyNodeCache_{Red_SkipPending,Red_NoEvict,Red_CacheHuge,Red_DropOnFail,Red_RootWithoutNodes,Red_FinishAfterFail}.cfg (RED)",
        tiers: &[Boundary],
        bound_by: "",
    },
    Property {
        // A sweep's candidates are one bounded page. The delete transaction
        // reads the live roots itself, validated, so a root published before
        // its commit re-runs it. A tree edit's nodes wait in memory and
        // commit in the transaction that publishes their root. The writer
        // stages unproven nodes it read from its snapshot, and aborts if a
        // descendant's bytes are missing. The sole publication owner supplies
        // the complete root list that both paths read.
        family: "Prolly tree node store and cache",
        name: "SweepKeepsLiveRoots: a page sweep racing a root's publication never deletes a node the live root names",
        axis: Tla,
        anchor: "crates/engine/storage/src/stores/prolly_nodes.rs ProllyNodes::reclaim, node_keys, ReclaimNodes::run, mark_roots, read_roots, ProllyNodes::put, ProllyNodes::publish; crates/engine/storage/src/stores/prolly_nodes/publish.rs PublishNodes::run, PublishNodes::write_reachable, PreviousTree::contains; crates/engine/storage/src/stores/prolly_nodes/schedule.rs run_schedule; crates/foundation/prolly/src/tree.rs collapse",
        model_ref: "MC_ProllyNodeReclaim_{Green,Green_MissingDescendant}.cfg (GREEN) / MC_ProllyNodeReclaim_{Red_FixedRoots,Red_NoValidation,Red_PutAlone,Red_DeleteMarked,Red_TrustStored,Red_NoRestageStored,Red_IgnoreMissingDescendant}.cfg (RED)",
        tiers: &[Boundary],
        bound_by: "crates/engine/storage/src/stores/prolly_nodes_publish_tests.rs sweep_protects_all_trees_only_while_the_publication_owner_lists_them, the_scheduler_reclaims_old_nodes_and_keeps_the_live_root; crates/engine/storage/src/stores/prolly_nodes_publish_tests/reuse.rs publication_rewrites_a_stored_subtree_outside_the_live_roots, publication_refuses_a_stored_subtree_with_a_missing_descendant",
    },
    Property {
        // The data rule the delete applies: a node is deleted exactly when
        // it is on the page and the live marks do not name it, so a marked
        // node never is.
        family: "Prolly tree node store and cache",
        name: "reclaimDeletesOnlyUnmarked / reclaimKeepsMarked",
        axis: Lean,
        anchor: "crates/engine/storage/src/stores/prolly_nodes.rs ReclaimNodes::run, mark_roots",
        model_ref: "ProllyTree (lake build)",
        tiers: &[Boundary],
        bound_by: "",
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
