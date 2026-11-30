use super::{Axis::*, Property, Tier::*};

/// The crates this family's models cover.
pub(super) const CRATES: &str = "storage";

pub(super) const PROPERTIES: &[Property] = &[
    Property {
        // The automatic split reserves half the budget for the block cache and
        // one sixteenth for each of six write buffers, capped at 64 MiB, so it
        // never asks for more than the operator gave the store.
        family: "Store memory budget",
        name: "split_fits: a budget of at least 16 MiB reserves no more than the budget itself",
        axis: Lean,
        anchor: "crates/engine/storage/src/backends/regolith/tuning.rs MemoryBudget::of",
        model_ref: "StoreMemoryBudget (lake build)",
        tiers: &[Boundary],
        bound_by: "",
    },
];
