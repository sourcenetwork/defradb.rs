use super::{Axis::*, Property, Tier::*};

pub(super) const CRATES: &str = "db, p2p";

pub(super) const PROPERTIES: &[Property] = &[
    Property {
        family: "Certified compaction",
        name: "NoOverwrite / NoSkippedCut / NoPendingPrune / NoResurrection / NoSkippedEpoch / BoundedRetries",
        axis: Tla,
        anchor: "crates/database/db/src/block/compaction/checkpoint.rs stage_car_checkpoint, restore_staged_checkpoint_with_profile, plan_pruning; crates/database/p2p/src/sync/coordinator/dag_fetcher.rs recover_checkpoint; crates/database/db/src/block/compaction/watermark.rs install_collection_watermark",
        model_ref: "MC_CertifiedCompaction_{Green,Red_*}.cfg",
        tiers: &[Boundary],
        bound_by: "",
    },
    Property {
        family: "Certified compaction",
        name: "witness_membership / framed_injective / separate_frame",
        axis: Lean,
        anchor: "crates/database/db/src/block/compaction/checkpoint.rs history_root, HistoryWitness::verify, checkpoint_digest",
        model_ref: "CertifiedCompaction (lake build)",
        tiers: &[Boundary],
        bound_by: "",
    },
];
