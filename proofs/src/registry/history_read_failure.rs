use super::{Axis, Property, Tier};

pub(super) const CRATES: &str = "db, integration-test";
const PLAN: &str = "crates/database/db/src/read/versioned.rs collect_blocks_to_genesis, collect_history, find_block, refuse_pruned";
const CASE: &str = "tools/integration-test/tests/testo/query/simple/history_read.rs a_broken_link_fails_the_read_instead_of_erasing_a_field; crates/database/db/tests/read/history_read.rs a_failed_ancestor_read_is_not_a_pruned_or_missing_block";

pub(super) const PROPERTIES: &[Property] = &[
    Property {
        family: "A failed history read is not a missing field",
        name: "A failed history read is not a missing field",
        axis: Axis::Lean,
        anchor: PLAN,
        model_ref: "HistoryReadFailure.failed / pruned / skipped",
        tiers: &[Tier::Contract],
        bound_by: CASE,
    },
    Property {
        family: "A failed history read is not a missing field",
        name: "INV_Read",
        axis: Axis::Tla,
        anchor: PLAN,
        model_ref: "MC_HistoryReadFailure_{Green,Red_Skip,Red_Related,Red_Decode,Red_Reject,Red_Forget,Red_Always}.cfg",
        tiers: &[Tier::Contract],
        bound_by: CASE,
    },
];
