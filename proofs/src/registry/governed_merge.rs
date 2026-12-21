use super::{Axis::*, Property, Tier::*};

pub(super) const CRATES: &str = "db";

pub(super) const PROPERTIES: &[Property] = &[
    Property {
        family: "Governed merge contract",
        name: "INV_AcceptJustified / INV_RejectIntrinsic / INV_AwaitSound / L1_SettleableSettles",
        axis: Tla,
        anchor: "crates/database/db/src/merge/governance",
        model_ref: "MC_GovernanceContract_{Green,Green_FieldAwait,Green_GC,Green_IndexFull,Green_Nameable,Green_Recovery,Green_Withheld,Red_Absence,Red_GCNoFloor,Red_IndexFull,Red_NoDrain,Red_NoRecovery,Red_NoRetry}.cfg",
        tiers: &[Boundary],
        bound_by: "",
    },
    Property {
        family: "Governed merge contract",
        name: "GovernanceMerge refines GovernanceContract and redrives deferred composites",
        axis: Tla,
        anchor: "crates/database/db/src/merge/governance",
        model_ref: "MC_GovernanceMerge_{Green_Augmented,Green_CidOnly,Red_Mutant,Red_NoSweep,Red_SweepIndexed,Today}.cfg",
        tiers: &[Boundary],
        bound_by: "",
    },
    Property {
        family: "Governed merge contract",
        name: "INV_NoPublicationBeforeDurable / INV_DiscardClears / INV_AttemptIsolation / INV_DrainCommittedWaiters / INV_PublishCommittedKeys / LIVE_DurableHandoff",
        axis: Tla,
        anchor: "crates/database/db/src/merge/merge_handler/mod.rs record_wakes, clear_wakes, with_fresh_wakes, release_committed_composite; crates/database/db/src/merge/merge_handler/composite.rs applied_wake_keys; crates/database/db/src/merge/merge_handler/batch.rs run_attempt, try_batch_merge_merge; crates/database/db/src/merge/merge_handler/dispatch.rs run_attempt, merge_with_retries, redrive_deferred; crates/database/db/src/merge/governance/judge.rs release_merged_composite, release_merged_composite_keys; crates/database/db/src/merge/governance/view.rs DbMergeView; crates/database/db/src/chunk/replace_late.rs mark_late_chunk_merged",
        model_ref: "MC_DependencyCommit_{Green,Red_PublishEarly,Red_KeepAborted,Red_WaitersAtGrant,Red_DropLinked,Red_DropImmutable,Red_SkipFallback}.cfg",
        tiers: &[Contract],
        bound_by: "crates/database/db/tests/merge/collection_history_control.rs collection_commit_releases_an_immutable_field_waiter, a_batch_commit_releases_an_immutable_field_waiter, a_batch_commit_releases_a_waiter_registered_after_its_grant, a_discarded_batch_keeps_an_immutable_field_waiter_deferred, attempts_do_not_share_wake_keys; crates/database/db/tests/merge/dispatch_retry.rs a_single_retry_discards_uncommitted_wakes; crates/database/db/tests/merge/batch_retry.rs a_batch_retry_discards_uncommitted_wakes; crates/database/db/tests/merge/chunk_embedding_switch.rs late_old_gen_chunk_waits_for_unmerged_source_cid_and_redrives_after_batch_commit",
    },
    Property {
        family: "Governed merge contract",
        name: "DependencyCommit.record_other_attempt / discard_other_attempt / retry_has_no_old_keys / take_requires_commit / take_committed_once / take_other_attempt",
        axis: Lean,
        anchor: "crates/database/db/src/merge/merge_handler/mod.rs record_wakes, with_fresh_wakes, clear_wakes, release_committed_composite; crates/database/db/src/merge/merge_handler/composite.rs applied_wake_keys; crates/database/db/src/merge/merge_handler/batch.rs run_attempt, try_batch_merge_merge; crates/database/db/src/merge/merge_handler/dispatch.rs run_attempt, merge_with_retries",
        model_ref: "DependencyCommit.lean",
        tiers: &[Contract],
        bound_by: "crates/database/db/tests/merge/collection_history_control.rs attempts_do_not_share_wake_keys, a_discarded_batch_keeps_an_immutable_field_waiter_deferred, a_batch_commit_releases_a_waiter_registered_after_its_grant; crates/database/db/tests/merge/dispatch_retry.rs a_single_retry_discards_uncommitted_wakes; crates/database/db/tests/merge/batch_retry.rs a_batch_retry_discards_uncommitted_wakes",
    },
];
