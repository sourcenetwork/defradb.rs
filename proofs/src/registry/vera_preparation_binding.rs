use super::{Axis::*, Property, Tier::*};

pub(super) const CRATES: &str = "vera";

pub(super) const PROPERTIES: &[Property] = &[
    Property {
        family: "Vera preparation binding",
        name: "PreservesLineage / DistinctDirectory / PersistBeforeExpose: a mounted copy keeps its journal identity, a new directory has a fresh identity despite the same signer, and callers see only a durably recorded identity",
        axis: Tla,
        anchor: "crates/engine/vera/src/vera_rs/worker/journal_identity.rs open; crates/engine/vera/src/vera_rs/worker.rs NativeWorker::open, NativeWorker::journal_id, NativeWorker::require_journal, NativeWorker::validate_bound_send",
        model_ref: "MC_VeraWorkerJournalIdentity_{Green,Red_ExposeEarly,Red_ReuseDid,Red_Rotate}.cfg",
        tiers: &[Boundary],
        bound_by: "crates/engine/vera/src/vera_rs/worker/tests.rs journal_identity_distinguishes_a_new_directory_using_the_same_signer, an_old_backup_keeps_its_journal_identity_but_can_miss_an_attempt",
    },
    Property {
        family: "Vera preparation binding",
        name: "FailureTriesCleanup / UsableHasNoStaging: a failed write tries to remove its staging file, and reopen does not expose a worker until its abandoned reservation staging file is gone",
        axis: Tla,
        anchor: "crates/engine/vera/src/vera_rs/outcome_note.rs persist_before_rename, remove_staging; crates/engine/vera/src/vera_rs/worker/preparation_binding.rs Bindings::open",
        model_ref: "MC_VeraPreparationStaging_{Green,Red_NoFailedWriteCleanup,Red_NoReopenCleanup}.cfg",
        tiers: &[Boundary],
        bound_by: "crates/engine/vera/src/vera_rs/worker/tests.rs a_failed_reservation_rename_removes_only_its_staging_file, worker_reopen_cleans_the_reservation_orphan_before_allowing_use",
    },
    Property {
        family: "Vera preparation binding",
        name: "One application attempt owns the reserved SDK slot, and its handoff survives SDK acknowledgment until the application releases it",
        axis: Tla,
        anchor: "crates/engine/vera/src/vera_rs/worker.rs NativeWorker::prepare_bound, NativeWorker::finish_reserved_prepare, NativeWorker::acknowledge, NativeWorker::acknowledge_app_handoff, NativeWorker::check_write; crates/engine/vera/src/vera_rs/worker/preparation_binding.rs Bindings::open, Bindings::write, Bindings::retire_advanced",
        model_ref: "MC_VeraPreparationBinding_{Green,Red_Advance,Red_EarlyRetire,Red_Prune,Red_Reset,Red_RetainCalldata,Red_Steal,Red_Uncertain}.cfg",
        tiers: &[Boundary],
        bound_by: "crates/engine/vera/src/vera_rs/worker/tests.rs reservation_recovers_before_an_identical_caller_can_use_the_slot, an_unbound_pending_wire_cannot_be_retagged, a_fresh_sdk_signer_cannot_adopt_an_old_reservation, handoff_outlives_the_sdk_slot_and_replay_journal, uncertain_reservation_write_disables_the_worker_until_reopen",
    },
    Property {
        family: "Vera preparation binding",
        name: "Exact binding cannot alias another attempt or worker; the retained request encoding is injective and its digest binds the request under the explicit no-collision assumption",
        axis: Lean,
        anchor: "crates/engine/vera/src/vera_rs/worker.rs NativeWorker::prepare_bound, NativeWorker::bound_preparation; crates/engine/vera/src/vera_rs/worker/preparation_binding.rs Reservation::submission, Bindings::open, request_digest",
        model_ref: "VeraPreparationBinding (lake build)",
        tiers: &[Boundary],
        bound_by: "",
    },
];
