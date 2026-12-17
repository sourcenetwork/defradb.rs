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
        anchor: "crates/database/db/src/block/compaction/checkpoint.rs stage_car_checkpoint, restore_staged_checkpoint_with_profile, plan_pruning; crates/database/db/src/block/compaction/snapshot.rs LwwCheckpointSnapshot::install; crates/database/p2p/src/sync/coordinator/dag_fetcher.rs recover_checkpoint; crates/database/db/src/block/compaction/watermark.rs install_collection_watermark, evict_watermark_tombstones; crates/database/db/src/merge/merge_handler/composite.rs require_unretired_document; crates/surfaces/p2p-adapter/src/watermark_sync.rs prepare_document_sync",
        model_ref: "MC_CertifiedCompaction_{Green,Green_Boundary,Red_*,Witness_*}.cfg",
        tiers: &[Boundary],
        bound_by: "",
    },
    Property {
        family: "Certified compaction",
        name: "INV_NoUncoveredHead / INV_DischargedOnlyWithHead / INV_UncoveredNoHead / LIVE_JudgedSettles",
        axis: Tla,
        anchor: "crates/database/db/src/merge/merge_handler/collection.rs judge_linked_priorities_in, checkpoint_covers_link, process_collection_delta_body",
        model_ref: "MC_CollectionCompactedLink_{Green,Red_Foreign,Red_Unchecked}.cfg",
        tiers: &[Boundary],
        bound_by: "crates/database/db/tests/block/compaction.rs lww_checkpoint_snapshot_binds_current_heads_and_state",
    },
    Property {
        family: "Certified compaction",
        name: "HeldNotResent / RequestBound / Complete / Resolved / ProbeAfterCompletion / ProviderScoped / ProbeAfterLanding",
        axis: Tla,
        anchor: "crates/database/p2p/src/sync/coordinator/dag_fetcher.rs poll_fetch_blocks_with_reply, recover_checkpoint, ProviderFetchState; crates/database/p2p/src/sync/coordinator/rooted_request.rs rooted_request",
        model_ref: "MC_CheckpointProbe_{Green,Red_*}.cfg",
        tiers: &[Boundary],
        bound_by: "crates/database/p2p/src/sync/coordinator/checkpoint_probe_tests.rs a_fresh_receiver_probes_the_gap_without_reasking_the_root, an_ordinary_deep_history_with_a_verifier_keeps_one_rooted_request, a_held_root_deep_history_with_a_verifier_never_probes_at_depth_zero, a_held_root_completed_reply_never_authorizes_a_probe",
    },
    Property {
        family: "Certified compaction",
        name: "no_evidence_no_probe / probe_requires_matching_provider / probe_spends_only_its_provider / no_repeated_probe / attempt_reset_spends_evidence",
        axis: Lean,
        anchor: "crates/database/p2p/src/sync/coordinator/dag_fetcher.rs poll_fetch_blocks_with_reply, ProviderFetchState",
        model_ref: "CheckpointProbeBudget.no_evidence_no_probe / CheckpointProbeBudget.probe_requires_matching_provider / CheckpointProbeBudget.probe_spends_only_its_provider / CheckpointProbeBudget.no_repeated_probe / CheckpointProbeBudget.attempt_reset_spends_evidence",
        tiers: &[Boundary],
        bound_by: "crates/database/p2p/src/sync/coordinator/checkpoint_probe_tests.rs a_fresh_receiver_probes_the_gap_without_reasking_the_root, an_ordinary_deep_history_with_a_verifier_keeps_one_rooted_request, a_held_root_deep_history_with_a_verifier_never_probes_at_depth_zero, a_held_root_completed_reply_never_authorizes_a_probe",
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
