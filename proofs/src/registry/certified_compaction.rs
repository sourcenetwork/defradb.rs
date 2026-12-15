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
        name: "HeldNotResent / RequestBound / Complete / Resolved / ProbeAfterCompletion",
        axis: Tla,
        anchor: "crates/database/p2p/src/sync/coordinator/dag_fetcher.rs poll_fetch_blocks, poll_fetch_blocks_with_reply, recover_checkpoint; crates/database/p2p/src/sync/coordinator/rooted_request.rs rooted_request",
        model_ref: "MC_CheckpointProbe_{Green,Red_*}.cfg",
        tiers: &[Boundary],
        bound_by: "crates/database/p2p/src/sync/coordinator/checkpoint_probe_tests.rs a_fresh_receiver_probes_the_gap_without_reasking_the_root, an_ordinary_deep_history_with_a_verifier_keeps_one_rooted_request",
    },
    Property {
        family: "Certified compaction",
        name: "no_evidence_no_probe / probe_spends_evidence / no_repeated_probe",
        axis: Lean,
        anchor: "crates/database/p2p/src/sync/coordinator/dag_fetcher.rs poll_fetch_blocks_with_reply, ProviderFetchState",
        model_ref: "CheckpointProbeBudget.no_evidence_no_probe / CheckpointProbeBudget.probe_spends_evidence / CheckpointProbeBudget.no_repeated_probe",
        tiers: &[Boundary],
        bound_by: "crates/database/p2p/src/sync/coordinator/checkpoint_probe_tests.rs a_fresh_receiver_probes_the_gap_without_reasking_the_root, an_ordinary_deep_history_with_a_verifier_keeps_one_rooted_request",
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
