use super::{Axis::*, Property, Tier::*};

/// The crates this family's models cover.
pub(super) const CRATES: &str = "storage";

pub(super) const PROPERTIES: &[Property] = &[
    Property {
        // Half the budget goes to the block cache and the rest to the
        // memtables, sized against regolith's documented memtable bound
        // 2 * M * (W + c) + M * W, so the store never asks for more than the
        // operator gave it; old_split_exceeds_regolith_bound is the planted
        // bug of counting six bare write buffers.
        family: "Store memory budget",
        name: "split_fits / server_minimum_fits / accepted_fits / a_budget_that_leaves_no_write_buffer_is_refused / old_split_exceeds_regolith_bound: the automatic split and any accepted explicit sizes keep the block cache plus regolith's memtable bound within the budget, and a zero write buffer is refused",
        axis: Lean,
        anchor: "crates/engine/storage/src/backends/regolith/tuning.rs MemoryBudget::of, memtable_bound, StoreTuning::validate_for",
        model_ref: "StoreMemoryBudget (lake build)",
        tiers: &[Boundary],
        bound_by: "crates/engine/storage/src/backends/regolith/tuning.rs tests::a_budget_holds_regolith_memtable_bound; tools/integration-test/tests/testo/node/storage_tuning.rs a_store_sizing_the_store_cannot_hold_is_refused",
    },
];
