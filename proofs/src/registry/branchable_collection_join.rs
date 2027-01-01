use super::{Axis::*, Property, Tier::*};

/// The crates this family's models cover.
pub(super) const CRATES: &str = "db, acp, query, defra-node";

pub(super) const PROPERTIES: &[Property] = &[
    Property {
        // Adding a branchable collection under a policy in the default mode
        // or as a join of an object another identity owns: the request is
        // prepared, the provider observed, the collections staged, a remote
        // answer confirmed, the transaction committed and the collections
        // published, while objects are archived, retired, given away or
        // certified, the policy is routed to another home, node access is
        // revoked, the request is retried and its statement rolled back.
        // The design contract of `defra.acp.branchable.join_existing`,
        // written before its code: the tests bind it when the code lands.
        family: "Branchable collection join",
        name: "INV_NoForeignAdoption / INV_JoinNeverRegisters / INV_EvidenceMatchesTarget / INV_KeptTargetsVerified / INV_AtomicBatch / INV_LocalDecisionValidated / INV_RemoteObservationConfirmed / INV_RollbackRestoresState / INV_NoPrematurePublication / INV_AccessFollowsLiveAcp: the default mode never adopts another owner's collection object, a join registers nothing, every collection is decided on an answer read for it, a kept collection is checked, a request adds all of its collections or none, a Local ACP commit stands only on decisions that still hold, a remote answer is confirmed at commit, a rollback leaves nothing, nothing is published before it is durable, and later reads follow the provider's current state",
        axis: Tla,
        anchor: "crates/database/db/src/collection/acp.rs collection_to_register_acp; crates/engine/acp/src/dac.rs DocumentRegistration, DocumentACP::bind_transaction, DocumentACP::is_foreign_policy; crates/database/db/src/txn/mod.rs OwedAcpRegistration; crates/database/db/src/collection/ops/add/existing.rs Sorted; crates/database/db/src/collection/ops/add/if_missing.rs add_collections_prepared; crates/engine/query/src/txn/observed_owners.rs ObservedOwners::confirm",
        model_ref: "MC_BranchableCollectionJoin_{Green_Local,Green_Local_AllNew,Green_Remote,Green_Remote_AllNew,Red_ForeignAdoption,Red_JoinRegisters,Red_WeakEvidenceCache,Red_SkipKeptTarget,Red_PartialBatch,Red_UnvalidatedLocalRead,Red_SkipRemoteConfirm,Red_LeakyRollback,Red_PrematurePublish,Red_StaleAccess}.cfg",
        tiers: &[Boundary],
        bound_by: "",
    },
    Property {
        // The decision for one collection object by mode, and for a whole
        // request: the default mode accepts an existing object only under
        // the caller, a join accepts exactly a live object under the
        // expected owner and never registers, nothing is registered under
        // another deployment's policy, an answer read for another request
        // authorizes nothing, a request is all or nothing with its kept
        // collections checked, and a join leaves every access decision as
        // it was.
        family: "Branchable collection join",
        name: "BranchableCollectionRegistration.register_never_adopts_foreign_owner / join_succeeds_iff_eligible_live_and_owner_matched / join_never_registers / foreign_policy_never_registers / non_live_states_refused_by_join / join_failure_is_uniform / evidence_mismatch_rejected / evidence_for_another_request_is_refused / batch_all_or_nothing_including_kept / kept_target_with_wrong_owner_fails_the_join / mixed_sdl_fails_the_join / join_preserves_access_decisions",
        axis: Lean,
        anchor: "crates/database/db/src/collection/acp.rs collection_to_register_acp; crates/engine/acp/src/dac.rs DocumentRegistration, DocumentACP::is_foreign_policy, DocumentACP::canonical_actor; crates/database/db/src/txn/mod.rs OwedAcpRegistration; crates/database/db/src/collection/ops/add/existing.rs Sorted",
        model_ref: "BranchableCollectionRegistration.lean",
        tiers: &[Boundary],
        bound_by: "",
    },
];
