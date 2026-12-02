use super::{Axis::*, Property, Tier::*};

/// The crates this family's models cover.
pub(super) const CRATES: &str = "gents";

pub(super) const PROPERTIES: &[Property] = &[
    Property {
        // Per-field LWW is the DefraDB data model: fields are not atomic across
        // a record, so a converged claim can mix different claimants' fields.
        // Consumers fence on one field (gents: execution_generation).
        family: "Multi-instance claim",
        name: "INV_EventualUnique per field — each AgentRequest field converges to one LWW winner (priority, then bytes)",
        axis: Tla,
        anchor: "crates/building-blocks/crdt/src/field/lww.rs LwwField::merge; gents:crates/gents/src/request/lifecycle/claim.rs claim_inner (foreign substrate, not the defradb.rs binary)",
        model_ref: "MC_Claim_{Filtered_Eventual,Split_Eventual,Unfiltered_Eventual}.cfg",
        tiers: &[Boundary],
        bound_by: "",
    },
    Property {
        // RED witnesses, not guard mutants: CRDT-CAS is not execution-unique,
        // so consumers fence on one field rather than on the claim itself.
        family: "Multi-instance claim",
        name: "INV_ExecutionUnique does not hold — two instances can both claim from local pending views and Execute before the claim replicates, filtered or not",
        axis: Tla,
        anchor: "crates/building-blocks/crdt/src/field/lww.rs LwwField::merge; gents:crates/gents/src/request/lifecycle/claim.rs claim_inner (foreign substrate, not the defradb.rs binary)",
        model_ref: "MC_Claim_{Filtered_Execution,Unfiltered_Execution}.cfg",
        tiers: &[Boundary],
        bound_by: "",
    },
];
