use super::{Axis::*, Property, Tier::*};

/// The crates this family's models cover.
pub(super) const CRATES: &str = "workers";

pub(super) const PROPERTIES: &[Property] = &[
    Property {
        // A placed pool claims its CPUs in the process's ledger, one counter
        // per CPU: alone, moving each counter from 0 to 1 with one
        // compare-and-swap and giving back what it took when one CPU is
        // held; or shared, adding one whatever the counter was. After its
        // capped claims alone fail it shares and says so. Its Hold gives back
        // exactly what it raised once the pool and every thread placed
        // through it are gone. A network runtime sized from the machine
        // claims whole cores the same way, alone only, and gives up holding
        // nothing instead of sharing.
        family: "Worker pool CPU ledger",
        name: "INV_AloneTakesDisjoint / INV_AloneRunsAlone / INV_TakenAlone / INV_AllOrNothing / INV_HeldNeverFree / INV_CountExact / INV_DoneLeavesNothing / LIVE_StartEnds: placed pools never share a CPU unless one of them says it shares",
        axis: Tla,
        anchor: "crates/foundation/workers/src/ledger.rs Ledger::hold, Ledger::share, Hold::drop; crates/foundation/workers/src/placement/reserve.rs reserve, shared; crates/foundation/workers/src/placement/edge.rs EdgeCores::reserve_on, EdgeCores::reserve; crates/foundation/workers/src/pool/placer.rs Placer::holding; crates/foundation/workers/src/pool/start.rs Pool::start_in; crates/foundation/edge/src/platform/native.rs build",
        model_ref: "MC_CpuLedger_{Green,Green_Edge,Red_SplitTake,Red_NoRollback,Red_ReleaseLoser,Red_ShareUncounted,Red_NoAttemptCap,Red_ReleaseEarly,Red_RunOutsideHold,Red_DoubleRelease,Red_ForgetHold,Red_EdgeNoCap}.cfg",
        tiers: &[Boundary],
        bound_by: "",
    },
    Property {
        family: "Worker pool CPU ledger",
        name: "INV_AtLeastOne / INV_WithinUsable / INV_AtMostPerformance / INV_EfficiencyAbsorbs / INV_EfficiencyCovers / INV_PerformanceGivesRest / INV_NoPerformance: auto sizing honors the quota and the floor of one, lets efficiency cores absorb the set-aside first and performance cores give up exactly the uncovered share before the cap and floor, never exceeds the performance cores when there are any, and otherwise uses the usable CPUs less the set-aside with the same floor",
        axis: Tla,
        anchor: "crates/foundation/workers/src/placement/mod.rs auto_count, set_aside; crates/foundation/workers/src/config/mod.rs Workers::Auto",
        model_ref: "MC_WorkerAutoCount_{Green,Red_NoQuota,Red_NoEfficiencySetAside,Red_NoMinimum,Red_EarlyReturn,Red_NoHybridBase,Red_NoPerformanceSetAside,Red_OverPerformanceSetAside,Red_CoveredPerformance}.cfg",
        tiers: &[Boundary],
        bound_by: "crates/foundation/workers/src/placement/tests.rs auto_on_a_heterogeneous_chip_gives_performance_cores_the_set_aside_the_efficiency_cores_cannot_hold, auto_on_a_heterogeneous_chip_keeps_every_performance_core_when_efficiency_cores_cover_the_set_aside, auto_on_a_heterogeneous_chip_applies_the_quota_after_the_set_aside, auto_on_a_heterogeneous_chip_respects_a_lower_quota, auto_on_a_performance_only_chip_leaves_its_set_aside_within_the_quota, auto_is_cores_minus_the_edge_and_compaction_within_the_quota, auto_keeps_unknown_cores_out_of_the_efficiency_share, auto_keeps_one_hybrid_worker_when_the_quota_cannot_cover_the_set_aside",
    },
    Property {
        family: "Worker pool CPU ledger",
        name: "hold_all_or_nothing / rollback_restores / hold_won_alone / hold_step / share_step / release_alone_step / release_shared_step: a claim alone takes all or nothing, the counters stay exact, Holds claimed alone stay apart",
        axis: Lean,
        anchor: "crates/foundation/workers/src/ledger.rs Ledger::hold, Ledger::share, Hold::drop",
        model_ref: "CpuLedger.{Hold,Count,Exclusive} (lake build)",
        tiers: &[Boundary],
        bound_by: "",
    },
    Property {
        family: "Worker pool CPU ledger",
        name: "never_zero / within_usable / at_most_performance / efficiency_absorbs / efficiency_covers / performance_gives_rest / no_performance",
        axis: Lean,
        anchor: "crates/foundation/workers/src/placement/mod.rs auto_count, set_aside; crates/foundation/workers/src/config/mod.rs Workers::Auto",
        model_ref: "WorkerAutoCount (lake build)",
        tiers: &[Boundary],
        bound_by: "crates/foundation/workers/src/placement/tests.rs auto_on_a_heterogeneous_chip_gives_performance_cores_the_set_aside_the_efficiency_cores_cannot_hold, auto_on_a_heterogeneous_chip_keeps_every_performance_core_when_efficiency_cores_cover_the_set_aside, auto_on_a_heterogeneous_chip_applies_the_quota_after_the_set_aside, auto_on_a_heterogeneous_chip_respects_a_lower_quota, auto_on_a_performance_only_chip_leaves_its_set_aside_within_the_quota, auto_is_cores_minus_the_edge_and_compaction_within_the_quota, auto_keeps_unknown_cores_out_of_the_efficiency_share, auto_keeps_one_hybrid_worker_when_the_quota_cannot_cover_the_set_aside",
    },
];
