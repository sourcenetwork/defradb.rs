use super::{Axis::*, Property, Tier::*};

/// The crates this family's models cover.
pub(super) const CRATES: &str = "p2p";

pub(super) const PROPERTIES: &[Property] = &[
    // The chain is the fetchable DAG after walk_uncovered_links excludes
    // collection links covered by installed, verified checkpoints. This
    // family bounds network walks, not the safety of those certificates.
    Property {
        family: "Depth-cut DAG fetch",
        name: "INV_HistoryNotResent / INV_RoundsLogarithmic / LIVE_Completes",
        axis: Tla,
        anchor: "crates/database/p2p/src/sync/car.rs collect_dag_blocks_within; crates/database/p2p/src/sync/coordinator/closure_depth.rs ClosureDepth::widen; crates/database/p2p/src/sync/coordinator/dag_fetcher.rs fetch_dag_attempt",
        model_ref: "MC_DepthCutFetch_{Green,Red_*}.cfg",
        tiers: &[Boundary],
        bound_by: "",
    },
    Property {
        family: "Depth-cut DAG fetch",
        name: "within_iff_level / deep_block_not_served / within_le / cut_le_cap / cut_ge_pow / cut_reaches",
        axis: Lean,
        anchor: "crates/database/p2p/src/sync/car.rs collect_dag_blocks_within; crates/database/p2p/src/sync/coordinator/closure_depth.rs ClosureDepth::initial, ClosureDepth::widen",
        model_ref: "CarClosureDepth (lake build)",
        tiers: &[Boundary],
        bound_by: "",
    },
];
