use super::{Axis::*, Property, Tier::*};

/// The crates this family's models cover.
pub(super) const CRATES: &str = "design, p2p, defra-node";

pub(super) const PROPERTIES: &[Property] = &[
    Property {
        // Design model ahead of code: nothing in DefraDB runs the engine yet.
        // It models Commonware's simplex as implemented, with terms of one
        // view and every count taken by weight. Four seats over three views
        // is not checked. The Red_Limit_ configurations, Red_EveryLeaderLies
        // and Red_NoProgressBeforeSettle are limits, not guards: where every
        // seat must sign one offline seat stops every view, a vote lost
        // between journal and send is never sent, and a seat that outweighs
        // the bound and lies forks alone. Findings: a finalize vote is not a
        // promise to stay on one chain (Red_ReachesHonestFinalizeVotesConflict),
        // above the bound one honest node holds two rival finalizations
        // (Red_ObserverHoldsTwoFinalizations), and once a quorum lies a fork
        // can convict nobody (Red_UnaccountableFork), and with weights 3 and
        // 1 a light node certifies a block whose parent only the proposer
        // checked (Red_HeavyProposerVouchesAlone). The leader's early vote of
        // a pipelined handoff is not modelled.
        family: "Simplex",
        name: "INV_Agreement / INV_NoConflictHeld / INV_NodesAgree / INV_NotBoth / INV_OneFinalization / INV_OneNotarization / INV_ParentNotarized / INV_SkippedNullified / INV_CoveredWasNotarized / INV_ParentCheckedByAnother / INV_HonestNeverFaulty / INV_SentIsJournaled / INV_Accountable / INV_OnePlaceConvicts / PROP_LostStaysLost / PROP_Unlocks / PROP_GoodViewFinalizes / PROP_FinalReachesNodes / PROP_NullifyGoesOut / PROP_NotarizedViewFinalizes: while the lying weight stays within the bound of a quorum worked out as the smallest weight above two thirds, finalized blocks lie on one hash-linked chain, no honest node holds two rival finalizations and a view is never both finalized and nullified, and every final block was notarized; no honest seat produces fault evidence across a crash, and a vote lost between journal and send stays lost; two certificates in one view convict weight 2q - w for any number of liars; and once the network settles a split, silent or vote-losing view is nullified and left and a view that can be relied on is finalized",
        axis: Tla,
        anchor: "crates/database/db/src/block/verify.rs verify_block_signature",
        model_ref: "MC_Simplex_{Green,Green_Accountable_BothClean,Green_Accountable_CleanDirty,Green_Accountable_DirtyClean,Green_Accountable_LowQuorum,Green_Accountable_LowQuorumClean,Green_Accountable_OneView,Green_AppRefuses,Green_AppRefusesOneView,Green_BeyondQuorum_OnePlaceConvicts,Green_Crash,Green_CrashTwoViews,Green_CrashTwoViewsRivals,Green_FiveSeats,Green_FiveSeatsTwoViews,Green_GradualLiar,Green_GradualLiarTwoViews,Green_HonestLeadsFirst,Green_Live_HeavyAlone,Green_Live_LiarSignsEverything,Green_Live_OneSeat,Green_Live_SilentLeader,Green_Live_SplitThenFinal,Green_Live_SplitUnlocks,Green_Live_ThreeSeats,Green_Live_ThreeSeatsCrash,Green_Live_TwoSeats,Green_Nodes,Green_NodesOneView,Green_NodesRivals,Green_OneSeat,Green_ThreeSeats,Green_ThreeViews,Green_TwoSeats,Green_Weights121,Green_Weights211,Green_Weights31,Green_Weights31AppRefuses,Red_EveryLeaderLies,Red_FinalizeAfterNullify,Red_HeavyProposerVouchesAlone,Red_Limit_HeavyLiar211,Red_Limit_HeavyLiar31,Red_Limit_JournaledVoteLost,Red_Limit_LostFinalizeStalls,Red_Limit_OneSeatOffline,Red_Limit_ThreeSeatsOneOffline,Red_Limit_TwoSeatsOneOffline,Red_LinkUnchecked,Red_LowQuorum,Red_NoProgressBeforeSettle,Red_NotarizeTwice,Red_NullifyAfterFinalize,Red_ObserverHoldsTwoFinalizations,Red_ParentNotNotarized,Red_ReachesBothFacesSeen,Red_ReachesCertifiedOnRefusedParent,Red_ReachesChainOfTwo,Red_ReachesConvicted,Red_ReachesCoveredTwoDown,Red_ReachesFinalAfterNullified,Red_ReachesFinalization,Red_ReachesFinalizeVotesConflictNoLiar,Red_ReachesFork,Red_ReachesForkBeyondQuorum,Red_ReachesForkNeedsNullify,Red_ReachesGoodViewPending,Red_ReachesHeavyAndLightFinalize,Red_ReachesHeavyDecidesAlone,Red_ReachesHonestFinalizeVotesConflict,Red_ReachesJournaledUnsent,Red_ReachesLostFinalizeCovered,Red_ReachesLostNotarizeUnlocked,Red_ReachesNodeFinal,Red_ReachesNullifiedAdvance,Red_ReachesNullifyLostForGood,Red_ReachesNullifyRetried,Red_ReachesRefusedThenFinal,Red_ReachesSplitThenFinal,Red_ReachesVoteLost,Red_SkippedNotNullified,Red_UnaccountableFork,Red_VoteBeforeDurable}.cfg",
        tiers: &[Boundary],
        bound_by: "",
    },
];
