use super::{Axis::*, Property, Tier::*};

/// The crates this family's models cover.
pub(super) const CRATES: &str = "db-index (vector)";

pub(super) const PROPERTIES: &[Property] = &[
    Property {
        family: "DiskANN merge rounds",
        name: "Drains — a backlog drains once writes and deletes stop (the patches owed fall under the consolidation threshold), because a round always does the first unit of work whatever it costs: link a vector, or patch a node owed one; INV_NoLostVector — and a cut anywhere in the plan loses no live vector",
        axis: Tla,
        anchor: "crates/database/db/src/index/vector/engine/diskann/merge.rs merge_plan, merge, plan_pending, through_after, has_room",
        model_ref: "MC_DiskAnnMergeProgress_Green.cfg (GREEN) / MC_DiskAnnMergeProgress_Red_NoProgressRule.cfg (RED)",
        tiers: &[Contract],
        bound_by: "crates/database/db/tests/vector/diskann_merge_budget.rs a_merge_stops_at_its_budget_and_the_next_plan_carries_on, a_budget_below_one_insert_still_links_one_insert_a_round",
    },
    Property {
        family: "DiskANN merge rounds",
        name: "INV_NoDanglingEdge — a consolidation round that patched only some of the nodes with an edge into a tombstone leaves the tombstones' records, deletes only the tombstones its plan took and that are still tombstones, and patches the planned tombstones' own edges, so no edge points at a deleted record however deletes, re-inserts and merges interleave with a plan and its round; INV_LiveVectorKeepsRecord — and a re-inserted tombstone keeps its record",
        axis: Tla,
        anchor: "crates/database/db/src/index/vector/engine/diskann/merge.rs merge_plan, merge, consolidate",
        model_ref: "MC_DiskAnnConsolidation_Green*.cfg (GREEN) / MC_DiskAnnConsolidation_Red_DeleteAfterPartial.cfg, MC_DiskAnnConsolidation_Red_DeleteUnplanned.cfg, MC_DiskAnnConsolidation_Red_SkipRecheck.cfg, MC_DiskAnnConsolidation_Red_SkipPlanned.cfg (RED)",
        tiers: &[Contract],
        bound_by: "crates/database/db/tests/vector/diskann_merge_budget.rs consolidation_runs_in_budgeted_rounds; crates/database/db/tests/vector/diskann_streaming.rs a_tombstone_re_inserted_after_the_plan_loses_its_edges_into_deleted_records",
    },
];
