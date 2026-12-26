use super::{Axis::*, Property, Tier::*};

/// The crates this family's models cover.
pub(super) const CRATES: &str = "p2p";

pub(super) const PROPERTIES: &[Property] = &[
    Property {
        family: "Have-set DAG fetch",
        name: "INV_MergeComplete / INV_NoForged / INV_HeldNotResent / INV_RoundsBounded / INV_Converges",
        axis: Tla,
        anchor: "crates/database/p2p/src/sync/car/region.rs collect_missing_region, Walk::mark_held, Walk::mark_wanted, Walk::serve_attachments, Walk::serve; crates/database/p2p/src/sync/coordinator/haves.rs haves_from_heads; crates/database/p2p/src/sync/coordinator/dag_fetcher.rs fetch_dag_attempt, held_below_root; crates/database/p2p/src/sync/coordinator/event_handler/car.rs drop_held_blocks",
        model_ref: "MC_ExactDagFetch_{Green,Green_Liar,Red_*}.cfg; MC_RootNamedFetch_{Green,Red_*}.cfg",
        tiers: &[Boundary],
        bound_by: "",
    },
    // INV_OneFetchPerDoc and INV_NoLostWakeup hold unconditionally.
    // INV_HeldNotResent holds while the unmodelled caps are not hit and no
    // local deletion removes a named root's closure: the document claim is
    // keyed by document ID alone, so every entry point shares it and the
    // pending-fetch registry gives one document at most one slot; each
    // document remembers at most MAX_HAVE_CIDS (16) completed roots (and
    // held_below_root caps supplied haves first, then walk-found merged heads,
    // with present blocks at 16/64), the claim and completed-root tables
    // hold at most MAX_DOC_CLAIMS (4096) documents, and a fetch past a full
    // claim table runs unguarded and never records its completed roots. The
    // model has no delete step and names Known = completed ∪ merged
    // unconditionally; the code validates handed roots and caller haves
    // through held_completed_roots / closure_is_held before naming them.
    Property {
        family: "Have-set DAG fetch",
        name: "INV_OneFetchPerDoc / INV_HeldNotResent / INV_NoLostWakeup",
        axis: Tla,
        anchor: "crates/database/p2p/src/sync/coordinator/doc_claim.rs DagFetchLimiter::claim_doc, DocClaim::drop; crates/database/p2p/src/sync/coordinator/dag_fetcher.rs poll_fetch_dag, held_completed_roots, closure_is_held",
        model_ref: "MC_DocFetchClaim_{Green,Red_*}.cfg",
        tiers: &[Boundary],
        bound_by: "",
    },
    Property {
        family: "Have-set DAG fetch",
        name: "INV_OneMarkWriter / INV_HeldNeverContends / INV_Lands",
        axis: Tla,
        anchor: "crates/database/p2p/src/sync/coordinator/event_handler/car.rs drop_held_blocks; crates/database/p2p/src/sync/manager/process/mod.rs try_acquire_car_storage_owners; crates/engine/storage/src/stores/blockstore.rs BlockWritesAttempt",
        model_ref: "MC_HeldBlockIngest_{Green,Red_*}.cfg",
        tiers: &[Boundary],
        bound_by: "",
    },
    Property {
        family: "Have-set DAG fetch",
        name: "wanted_served / served_held_is_asked / missing_is_served / receiver_complete / receiver_complete_present / fallback_complete_present / reach_lowers_priority",
        axis: Lean,
        anchor: "crates/database/p2p/src/sync/car/region.rs collect_missing_region, Walk::serve, fallback; crates/database/p2p/src/sync/coordinator/dag_fetcher.rs held_below_root",
        model_ref: "CarMissingRegion (lake build)",
        tiers: &[Boundary],
        bound_by: "",
    },
    Property {
        // Rooted request bounds cover ordinary available history, including
        // verifier-enabled receivers. Compacted gaps use CheckpointProbe;
        // exact certified-head recovery is not a rooted document fetch.
        family: "Have-set DAG fetch",
        name: "INV_HeldNotResent / INV_OneRequest / INV_BranchCut / INV_Converges / INV_ShedKeepsRootNamed for the rooted request",
        axis: Tla,
        anchor: "crates/database/p2p/src/sync/coordinator/rooted_request.rs rooted_request; crates/database/p2p/src/sync/coordinator/dag_fetcher.rs poll_fetch_blocks, poll_fetch_blocks_with_reply; crates/database/p2p/src/sync/coordinator/closure_depth.rs ClosureDepth::whole; crates/database/p2p/src/sync/car/region.rs collect_missing_region; crates/database/p2p/src/sync/coordinator/event_handler/car.rs drop_held_blocks",
        model_ref: "MC_RootNamedFetch_{Green,Red_*}.cfg",
        tiers: &[Boundary],
        bound_by: "",
    },
];
