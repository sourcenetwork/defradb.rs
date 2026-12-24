use super::{Axis::*, Property, Tier::*};

/// The crates this family's models cover.
pub(super) const CRATES: &str = "design, p2p, defra-node";

pub(super) const PROPERTIES: &[Property] = &[
    Property {
        // Design model ahead of code: nothing builds a statement or keeps evidence
        // yet. The anchor is the signature check a statement relies on. Receivers
        // that see three rival statements may hold different pairs of one fork
        // (Red_ExactPairAtCapacity is a limit, not a guard).
        family: "Protocol statement",
        name: "TypeOK / HonestClear / ProofRequired / BodyVerdicts / StorageBound / IsolatedClear / ConvictionsLast / ForkSpreads / ExactProofSpreads: the honest signer stays clear across a crash and retry, equal bodies give both receivers the independently expected verdict, and convictions last. Two entries per admitted author, domain and position suffice for a split fork to convict throughout its fixed component under fair delivery of each statement between neighbors. Exact pairs spread with two rival payloads",
        axis: Tla,
        anchor: "crates/database/db/src/merge/merge_handler/signature.rs verify_signature_data",
        model_ref: "MC_StatementStream_{Green_FullWriter,Green_Line,Green_Partition,Green_ThreePayloads,Red_Admission,Red_Capacity,Red_DocumentSiblings,Red_EarlyPublish,Red_Envelope,Red_EnvelopeVerdicts,Red_ExactPairAtCapacity,Red_Hearsay,Red_NoRelay,Red_ReachesHonestReplay,Red_ReachesPartition,Red_ReachesRewrappedWriter,Red_ReachesSharedBodiesDifferentWraps,Red_ReachesSharedConviction}.cfg",
        tiers: &[Boundary],
        bound_by: "",
    },
    Property {
        // The decisions the models take their cases from. Proved for every
        // committee size; the cases the file prints have no Rust consumer yet.
        family: "Protocol statement",
        name: "isFork_comm / replay_is_no_fork / other_position_is_no_fork / other_domain_is_no_fork / honest_author_is_never_forked / other_epoch_is_no_fork / double_vote_is_fork / voter_holds_a_seat / no_quorum_certifies_nothing / same_claim_blames_nobody / two_certificates_convict / one_winner / wellFormed_bound / policy_is_engine_formula: the fork and certificate decisions over weighted seats, with agreement and accountability for every committee, and a quorum of the smallest weight above two thirds",
        axis: Lean,
        anchor: "crates/database/db/src/merge/merge_handler/signature.rs verify_signature_data",
        model_ref: "ProtocolStatement (lake build)",
        tiers: &[Boundary],
        bound_by: "",
    },
];
