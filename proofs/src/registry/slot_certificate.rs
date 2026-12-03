use super::{Axis::*, Property, Tier::*};

/// The crates this family's models cover.
pub(super) const CRATES: &str = "design, p2p, defra-node";

pub(super) const PROPERTIES: &[Property] = &[
    Property {
        // Design model ahead of code: nothing votes, counts a certificate or gates
        // an effect on one yet. One round of voting locks under any contention
        // (Red_TwoClaimsLock, Red_ThreeClaimsLock, Red_SplitLocks and
        // Red_OfflineSeat are limits, not guards); unlocking belongs to Simplex.
        family: "Slot certificate",
        name: "INV_ExecutionUnique / INV_RunnerIsCertifiedClaimant / INV_OneWinner / INV_HonestNeverForks / INV_PublishedIsReserved / INV_Accountable / PROP_EveryNodeLearns / PROP_ClaimantRuns / PROP_VotedSlotDecides / PROP_StrandedVoteGetsOut: at most one node ever runs for a slot and it is the claimant of a claim certified in its own view by votes for that slot and committee epoch, no two nodes learn different winners, no honest seat votes twice across a crash, two rival certificates convict at least 2q - n seats (equal weights) and only liars, and an uncontended claim is learned by every connected node and run by its claimant",
        axis: Tla,
        anchor: "crates/database/db/src/merge/merge_handler/signature.rs verify_signature_data",
        model_ref: "MC_SlotCertificate_{Green,Green_Accountable_ThreeClaims,Green_BeyondThreshold,Green_FiveSeats,Green_OtherDomain,Green_Outsider,Green_ThreeClaims,Green_Uncontended,Red_AnyNodeRuns,Red_EpochUnbound,Red_LowQuorum,Red_NoCertificate,Red_OfflineSeat,Red_ReachesCertificate,Red_ReachesElsewhereIgnored,Red_ReachesLearnsNotRuns,Red_ReachesLearnsNotRuns_FiveSeats,Red_ReachesLearnsNotRuns_OtherDomain,Red_ReachesLearnsNotRuns_Outsider,Red_ReachesLearnsNotRuns_ThreeClaims,Red_ReachesOutsiderIgnored,Red_ReachesRepublish,Red_ReachesStrandedUncontended,Red_ReachesTwoCertificates,Red_ReachesTwoFaces,Red_ReachesTwoRunners,Red_ReachesUnrelatedDoubleVoter,Red_ReachesViewsDiffer,Red_SplitLocks,Red_ThreeClaimsLock,Red_TwoClaimsLock,Red_VoteBeforeDurable}.cfg",
        tiers: &[Boundary],
        bound_by: "",
    },
];
