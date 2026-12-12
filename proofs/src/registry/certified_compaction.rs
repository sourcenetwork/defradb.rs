use super::{Axis::*, Property, Tier::*};

pub(super) const CRATES: &str = "db, p2p";

pub(super) const PROPERTIES: &[Property] = &[
    Property {
        family: "Certified compaction",
        name: "preimage_eq_iff / preimage_injective_on_sorted / separate_frame / separate_u64 (actual bytes, bounded u64 lengths, raw 32-byte root)",
        axis: Lean,
        anchor: "crates/database/db/src/block/compaction/checkpoint.rs checkpoint_digest",
        model_ref: "CheckpointDigestBytes (lake build); imported by CertifiedCompaction",
        tiers: &[Boundary],
        bound_by: "",
    },
    Property {
        family: "Certified compaction",
        name: "NoOverwrite / NoSkippedCut / NoPendingPrune / NoResurrection / NoSkippedEpoch / BoundedRetries / NoRepeatedRestore / NoUnrelatedWitness",
        axis: Tla,
        anchor: "crates/database/db/src/block/compaction/checkpoint.rs stage_car_checkpoint, restore_staged_checkpoint_with_profile, plan_pruning; crates/database/p2p/src/sync/coordinator/dag_fetcher.rs recover_checkpoint; crates/database/db/src/block/compaction/watermark.rs install_collection_watermark",
        model_ref: "MC_CertifiedCompaction_{Green,Green_Boundary,Red_*,Witness_*}.cfg",
        tiers: &[Boundary],
        bound_by: "",
    },
    Property {
        family: "Certified compaction",
        name: "HeldNotResent / RequestBound / Complete",
        axis: Tla,
        anchor: "crates/database/p2p/src/sync/coordinator/dag_fetcher.rs poll_fetch_blocks; crates/database/p2p/src/sync/coordinator/rooted_request.rs rooted_request",
        model_ref: "MC_CheckpointProbe_{Green,Red_*}.cfg",
        tiers: &[Boundary],
        bound_by: "crates/database/p2p/src/sync/coordinator/checkpoint_probe_tests.rs verifier_keeps_the_one_request_rooted_fast_path, completed_rooted_gap_gets_one_exact_probe, unfinished_rooted_response_does_not_start_a_probe",
    },
    Property {
        family: "Certified compaction",
        name: "witness_membership / odd_membership (symbolic Merkle preimages, not digest byte encoding)",
        axis: Lean,
        anchor: "crates/database/db/src/block/compaction/checkpoint.rs history_root, HistoryWitness::verify",
        model_ref: "CertifiedCompaction (lake build)",
        tiers: &[Boundary],
        bound_by: "",
    },
];
