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
];
