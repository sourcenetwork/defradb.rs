use super::{Axis::*, Property, Tier::*};

/// The crates this family's models cover.
pub(super) const CRATES: &str = "db, query, storage, p2p, p2p-adapter";

pub(super) const PROPERTIES: &[Property] = &[
    Property {
        family: "Retry input and marker fencing",
        name: "INV_ProviderOncePerContext / INV_PreparedAnswerReused / INV_NewRegistrationSurvivesOldAck / ACT_NewRegistrationSurvivesOldClear",
        axis: Tla,
        anchor: "crates/engine/query/src/error.rs QueryError::NeedsInput; crates/database/db/src/write/autocommit/create.rs create_many_with_resolved_inputs; update.rs update_with_projected_resolved_inputs; delete.rs delete_with_resolved_inputs; crates/database/db/src/write/create.rs embed, compute_many; crates/engine/query/src/prepared.rs; crates/engine/query/src/runner/prepare.rs prepare_mutations; crates/engine/query/src/runner/mutation.rs authorize_mutation, authorize_truncate; crates/engine/storage/src/stores/peerstore.rs register/complete/clear retry scope",
        model_ref: "MC_RetryPreparedInputs_{Green,Red_*}.cfg / MC_RetryMarkerGeneration_{Green,Red_*}.cfg",
        tiers: &[Boundary],
        bound_by: "",
    },
    Property {
        family: "Retry input and marker fencing",
        name: "INV_SweepReadsBounded / LIVE_VanishedMarkerDischarged / INV_SentOnlyWithShare / LIVE_UnsharedMarkerDischarged — a sweep tick reads one probe and at most one page of markers; a purged document's marker is discharged under scheduler fairness only; a replay asks share, and one the share gate refuses sends nothing and discharges its marker",
        axis: Tla,
        anchor: "crates/surfaces/p2p-adapter/src/retry.rs run_retry_pass; crates/engine/storage/src/stores/peerstore.rs get_retry_page, load_scope_markers, reschedule_retry_peer_for_incarnation; crates/database/db/src/merge/push_docs.rs retry_doc; crates/database/db/src/merge/push_docs_share.rs SendCheck::allows; crates/database/db/src/merge/push_docs_common.rs complete_document_retry_if_absent",
        model_ref: "MC_RetryMarkerGeneration_{Green,Green_Share,Red_UnboundedReads,Red_KeepVanished,Red_NoRotation,Red_NoShareGate,Red_KeepUnshared}.cfg",
        tiers: &[Boundary],
        bound_by: "tools/integration-test/tests/testo/acp/dac/p2p/share.rs a_replicator_that_never_gains_share_is_left_nothing_to_retry",
    },
    Property {
        family: "Retry input and marker fencing",
        name: "INV_QueuedPushOwnsLiveMarker — admission requires current durable ownership and elapsed backpressure",
        axis: Tla,
        anchor: "crates/engine/storage/src/stores/peerstore.rs admit_push_scope; crates/surfaces/p2p-adapter/src/retry.rs spawn_failure_recorder; crates/database/p2p/src/sync/coordinator/push_worker.rs run_push_job",
        model_ref: "MC_RetryPushAdmission_{Green,Red_*}.cfg",
        tiers: &[Boundary],
        bound_by: "",
    },
    Property {
        family: "Retry input and marker fencing",
        name: "ACT_RegistrationCannotCrossFence — allocated registrations preserve peer incarnation and marker order",
        axis: Tla,
        anchor: "crates/engine/storage/src/stores/peerstore.rs RegisterScopeMarkerAttempt; create_replicator; crates/engine/storage/src/stores/peerstore/scope_batch.rs record_prepared_steps",
        model_ref: "MC_RetryRegistrationFence_{Green,Red_NoEpoch,Red_NoOrder,Red_FallbackRebind}.cfg",
        tiers: &[Boundary],
        bound_by: "",
    },
    Property {
        family: "Retry input and marker fencing",
        name: "replacementRefused / newerMarkerPreserved",
        axis: Lean,
        anchor: "crates/engine/storage/src/stores/peerstore/scope_batch.rs record_prepared_steps; crates/engine/storage/src/stores/peerstore.rs RegisterScopeMarkerAttempt::run",
        model_ref: "RetryScopeBatch (lake build)",
        tiers: &[Boundary],
        bound_by: "",
    },
    Property {
        family: "Retry input and marker fencing",
        name: "INV_FanOutPeerLocal — a write's registrations run at once, one replicator's rejected registration leaves every other replicator's marker and job, and the write queues only once every registration is decided",
        axis: Tla,
        anchor: "crates/database/p2p/src/sync/coordinator/broadcast.rs admit_replicator_push; broadcast_tests.rs fanout_registration_failure_is_peer_local, fanout_registrations_run_at_once",
        model_ref: "MC_RetryRegistrationFence_{Green,Red_FanOutAbort,Red_NoJoin}.cfg",
        tiers: &[Boundary],
        bound_by: "",
    },
    Property {
        family: "Retry input and marker fencing",
        name: "INV_OnePeerAtATime / INV_PeerOrder / INV_AnsweredOnlyWhenDurable / INV_FailureCostsOnlyItsRecord / LIVE_EveryRecordAnswered — the failure recorder runs a peer's records in its peer's lane, one transaction per peer per round and in the order sent, answers a sender with a marker only once its record is durable, retries a failed transaction's prepared records separately so a failure refuses only the record whose own attempt fails, and answers every record",
        axis: Tla,
        anchor: "crates/surfaces/p2p-adapter/src/retry.rs spawn_failure_recorder, lane_of, run_lane, record_peer, record_run; crates/engine/storage/src/stores/peerstore/scope_batch.rs Peerstore::record_scopes; peerstore_scope_batch_tests.rs an_error_costs_only_its_own_record",
        model_ref: "MC_RetryRecorderLanes_{Green,Red_ScopeLanes,Red_RecordPerTxn,Red_AnswerEarly,Red_FailWholeRun}.cfg",
        tiers: &[Boundary],
        bound_by: "",
    },
    Property {
        family: "Retry input and marker fencing",
        name: "INV_EveryMarkerScheduled — an ack or empty-peer clear deletes a peer's schedule row only when a validated scan found no marker, and a registration that saw the row is aborted by its validated row read, so a registration that commits meanwhile is never left unscheduled",
        axis: Tla,
        anchor: "crates/engine/storage/src/stores/peerstore.rs scope_markers_left, walk_scope_markers, CompleteMarker, ClearPeer, RegisterScopeMarkerAttempt; crates/engine/storage/src/stores/peerstore_schedule_race_tests.rs",
        model_ref: "MC_RetryPeerSchedule_{Green,Red_PlainScan,Red_UnvalidatedRowRead}.cfg",
        tiers: &[Boundary],
        bound_by: "",
    },
    Property {
        // One retry clock per peer serves all of its markers. An acknowledged
        // delivery, live, fenced by a newer marker generation, or replayed,
        // returns it to the first rung, never later than it was, so the next
        // failure charges the second rung; a new marker and a reconnect keep
        // the rung, so a peer that keeps failing climbs the ladder however
        // often local writes touch it; and the sweep reads a deadline past
        // the longest rung, left by a backward clock step, as due. A document
        // the peer holds no share on is never sent, live or replayed, and its
        // refusal completes its marker with no acknowledged heads and counts
        // in its pass as neither progress nor failure. Red_RefusalIsProgress
        // plants the old rule, under which a pass with a refusal and a failure
        // restarted the clock.
        family: "Retry input and marker fencing",
        name: "ACT_DeliveryRestarts / ACT_SilentPeerBacksOff / INV_HeldWithinLongestRung / ACT_SentOnlyWithShare — a delivery restarts the peer clock and nothing else does, a share refusal included, no deadline holds past the longest rung, and nothing reaches a peer without share",
        axis: Tla,
        anchor: "crates/engine/storage/src/stores/retry_info.rs RetryInfo::restart_after_delivery, RetryInfo::bounded_by, RetryInfo::bump_with_schedule; crates/engine/storage/src/stores/peerstore.rs PeerstoreRetryAttempt::{CompleteMarker, Reschedule, Restart, Activate}, RegisterScopeMarkerAttempt, Peerstore::load_scope_markers; crates/surfaces/p2p-adapter/src/retry.rs run_retry_pass, record_failure; crates/database/p2p/src/sync/coordinator/push_worker.rs run_push_job, report_not_shared; crates/database/db/src/merge/push_docs_common.rs complete_document_retry_if_current; crates/database/db/src/merge/push_docs.rs retry_doc",
        model_ref: "MC_RetrySchedule_{Green,Green_Share,Red_KeepRung,Red_SupersededKeepsRung,Red_ReplayKeepsRung,Red_RegisterRestarts,Red_ActivateRestarts,Red_ClockBackHolds,Red_NoShareGate,Red_RefusalIsProgress}.cfg",
        tiers: &[Boundary],
        bound_by: "",
    },
    Property {
        family: "Retry input and marker fencing",
        name: "restart_rung_le_one / restart_never_later / restart_within_first_rung / restart_respects_backpressure / bump_climbs",
        axis: Lean,
        anchor: "crates/engine/storage/src/stores/retry_info.rs RetryInfo::restart_after_delivery, RetryInfo::bump_with_schedule",
        model_ref: "RetrySchedule (lake build)",
        tiers: &[Boundary],
        bound_by: "",
    },
    Property {
        family: "Retry input and marker fencing",
        name: "refusal_keeps_clock / last_completion_deletes / ack_restarts / failed_pass_climbs / refusal_is_neutral / refused_pass_climbs / refusal_and_failure_climb",
        axis: Lean,
        anchor: "crates/engine/storage/src/stores/peerstore.rs PeerstoreRetryAttempt::{CompleteMarker, Restart}; crates/surfaces/p2p-adapter/src/retry.rs run_retry_pass, Replayed; crates/database/db/src/merge/push_docs.rs retry_doc, RetryOutcome; crates/database/p2p/src/sync/coordinator/push_worker.rs report_not_shared",
        model_ref: "RetrySchedule (lake build)",
        tiers: &[Boundary],
        bound_by: "",
    },
];
