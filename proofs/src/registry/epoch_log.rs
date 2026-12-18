use super::{Axis::*, Property, Tier::*};

/// The crates this family's models cover.
pub(super) const CRATES: &str = "design, p2p, defra-node";

pub(super) const PROPERTIES: &[Property] = &[
    Property {
        // Design model ahead of code: nothing writes or judges a log block
        // yet. The log is one governed document; the model instantiates
        // GovernanceContract and checks that each of its steps is a step
        // of that contract (safety only; the contract's liveness, index
        // capacity, restarts and forgetting are not exercised). The engine
        // is an assumed component. The Red_Limit_ configurations are
        // limits, not guards: a lying sole founder splits readers that
        // hold one head each, a node that does not sync never learns of
        // the second head, a founder that lied at the handoff is not
        // noticed by a node that pinned one side, a node with no anchor
        // follows a forgery it alone is shown, a retired key that keeps a
        // seat lies after a break, an everyone-needed committee stops on
        // one unreachable seat, an invalid finalization stays silent
        // while every honest seat is unreachable, and liars at or above a
        // third halt readers with two finalizations that convict nobody.
        family: "Epoch log",
        name: "REFINES_Contract / REF_NoSplit / REF_RejectIntrinsic / REF_AwaitSound / REF_AcceptHeld / INV_VerdictSound / INV_InForce / INV_BlocksValid / INV_SiblingsBothLand / INV_NoFalseHalt / INV_ReadAgreement / INV_ReadLinked / INV_ForkHalts / INV_RuleBreakHalts / INV_NoHonestConvicted / INV_NoHonestStopsInBound / INV_HaltAuthenticated / INV_AnchoredUnaffected / INV_SpineLinks / INV_HeldConflictStops / PROP_StopIsForever / PROP_ConflictSeen / PROP_EventuallyRead / PROP_Progress / PROP_ForkSeen / PROP_EngineBreakSeen: a log block is a composite of one governed document judged by a pure verdict that waits on its parent's content alone and refines the governance contract, sibling heads both land and halt the derived read, one content under two addresses is one block, a seat signs a checkpoint statement only after its engine finalizes and never stops while liars are within the bound, a refused finalization is published and halts every reader that holds it, and no honest seat is convicted",
        axis: Tla,
        anchor: "crates/database/db/src/merge/governance/validator.rs MergeValidator",
        model_ref: "MC_EpochLog_{Green_AcpParks,Green_BelowAnchor,Green_BeyondBound,Green_ConflictSeen,Green_EngineBreakSeen,Green_ForcedRemoval,Green_ForeignFinalizationRejected,Green_ForkInCurrentEpoch,Green_ForkSeen,Green_Founder,Green_FounderLive,Green_FourOneLiar,Green_Growth,Green_GrowthLive,Green_HeavyAmongFour,Green_HeavySeatDecidesAlone,Green_IndirectBreakSeen,Green_IndirectFinalization,Green_JoinerWithoutHistory,Green_JunkDefers,Green_LyingFounder,Green_LyingQuorum,Green_OutsiderTwoHeads,Green_PairPrefixReadable,Green_RetiredKeyTriesAll,Green_Retirement,Green_RetirementLive,Green_RetirementRefines,Green_RuleBreakHalts,Green_SevenSeats,Green_TerminalRuleHalts,Green_ThreeSeats,Green_TwoAddresses,Green_TwoHeadBlockHalts,Green_Weights,Green_WrongEpochStartRejected,Red_AnchorInVerdict,Red_EvidenceRemovesSeat,Red_FinForkConvicts,Red_FinNotBound,Red_ForksByAddress,Red_HeadCount,Red_Limit_FinForkConvictsNobody,Red_Limit_LiedAtHandoff,Red_Limit_LyingFounderSplitsReaders,Red_Limit_NoSyncNoHalt,Red_Limit_OneSeatOffline,Red_Limit_PairCannotRemove,Red_Limit_PairSeatOffline,Red_Limit_RetiredKeyStillSeated,Red_Limit_SilentWhenHonestOffline,Red_Limit_ThreeSeatOffline,Red_Limit_UnanchoredFollowsForgery,Red_NoApprovalRule,Red_NoBackwardLink,Red_NoDurableRecord,Red_NoTerminalRule,Red_ReachesAnchoredHalts,Red_ReachesAnchoredHoldsForgery,Red_ReachesBeyondFinPublished,Red_ReachesBeyondHalted,Red_ReachesCrashBeforeRelease,Red_ReachesDeferred,Red_ReachesFinPublished,Red_ReachesForeignRejected,Red_ReachesForkHalted,Red_ReachesFounderRead,Red_ReachesHeavyAlone,Red_ReachesIndirectBreakHalted,Red_ReachesIndirectRead,Red_ReachesJoinerReads,Red_ReachesJoinerReadsPruned,Red_ReachesJunkWaits,Red_ReachesKeyBroken,Red_ReachesLateReject,Red_ReachesLightSeatsRejected,Red_ReachesPairPrefixRead,Red_ReachesPairRead,Red_ReachesParked,Red_ReachesPartialSet,Red_ReachesReadsForgedSuccessor,Red_ReachesRefused,Red_ReachesRejected,Red_ReachesReleaseAfterCrash,Red_ReachesRemovalRead,Red_ReachesRemovedSeatRejected,Red_ReachesRetiredKeyRejected,Red_ReachesRuleBreakHalted,Red_ReachesRuleBreakKept,Red_ReachesSecondHandoffRead,Red_ReachesSevenRead,Red_ReachesTwoAddresses,Red_ReachesTwoHeadKept,Red_ReachesUnanchoredHalts,Red_ReachesVoteRead,Red_ReachesWeightsChanged,Red_ReceiptBeforeReserve,Red_ReserveAtVote,Red_RetiredKeyHaltsAnchored,Red_SeatSignsUnchecked,Red_SelfCertified,Red_SlotCounts,Red_StopNotDurable,Red_TwoHeadsAccepted,Red_UnauthenticatedEvidence,Red_VerdictReadsAcp,Red_VerdictReadsLocal}.cfg",
        tiers: &[Boundary],
        bound_by: "",
    },
    Property {
        // The decisions the seam model takes its cases from, proved for every
        // committee, every view of the blocks and every table of merged
        // documents; the cases the file defines have no Rust consumer yet.
        // Limits: the seat's record is every block it reserved, not the
        // highest; the verdict is one step handed its accepted entries, so
        // the retired-committee result is stated on entries and on reader
        // rows separately; a read can shrink above the anchor when a halt
        // comes; block and row digests are assumed not to collide.
        family: "Epoch log",
        name: "handoffValid_mono / checkpointCertified_eq_certified / two_checkpoints_convict / rival_rosters_blame_nobody / rival_roster_statements_never_fork / conflicting_finalizations_convict_nobody / honest_never_convicted / honest_never_convicted_later / recordAgrees_reject_stable / reserve_keeps_honest / committeeOf_depends_only_on_earlier / ruleOf_reject_persists / judge_needs_only_named_inputs / judge_decided_once_given / judge_depends_only_on_named_entries / verdict_is_final / judge_ignores_address / merged_is_authenticated / evidence_carries_accepted_quorum / unauthenticated_never_merges / accepted_rules_are_well_formed / finalization_never_accepted / several_heads_never_accepted / evidence_names_whom / child_of_terminal_takes_named_committee / retired_committee_cannot_build_on_handoff / merged_above_anchor_is_under_later_committee / door_never_splits / conflicting_finalizations_stop_in_either_order / stopped_seat_publishes_both / read_is_linked / halt_has_a_cause / halt_is_authenticated / halt_is_monotone / read_never_rewrites / readers_agree / anchored_higher_reads_the_rest / read_perm / read_ignores_unattached / below_never_leaves / mayPin_is_buried / buried_terminal_is_pinnable: approval and certification by weight; blame needs two certificates of one committee and seat numbers never cross committees; a record kept by the chain check is never convicted by any judge that holds at least what the seat held; the verdict on a document needs only accepted blocks it names, is final once given, and merges nothing whose named epoch start and rules are not the ones those accepted blocks give, so evidence and a halt carry the quorum of an accepted committee and a retired committee adds nothing at or above its handoff; a seat shown two conflicting finalizations stops in either order and publishes all it holds; the read is linked from the anchor, halts only for a cause in contents, stays halted, only grows while unhalted, goes by content and not order, keeps what is at and under the anchor, and pins only a terminal block buried under the next committee",
        axis: Lean,
        anchor: "crates/database/db/src/merge/governance/validator.rs MergeValidator",
        model_ref: "Checkpoint (lake build)",
        tiers: &[Boundary],
        bound_by: "",
    },
];
