use super::{Axis, Property, Tier};

pub(super) const CRATES: &str = "storage";
const ANCHOR: &str =
    "crates/engine/storage/src/backends/regolith/store.rs RegolithStore::close, StoreInner";
const CASES: &str = "crates/engine/storage/src/backends/regolith/slots.rs close_is_woken_by_the_last_transaction_that_ends, close_reports_a_transaction_still_open_at_its_deadline, a_dropped_close_can_be_resumed";

pub(super) const PROPERTIES: &[Property] = &[
    Property {
        family: "SharedStoreClose",
        name: "pending / retry / once",
        axis: Axis::Lean,
        anchor: ANCHOR,
        model_ref: "SharedStoreClose.pending / SharedStoreClose.retry / SharedStoreClose.once",
        tiers: &[Tier::Contract],
        bound_by: CASES,
    },
    Property {
        family: "SharedStoreClose",
        name: "INV_Final",
        axis: Axis::Tla,
        anchor: ANCHOR,
        model_ref: "MC_SharedStoreClose_{Green,Red_Reopen,Red_Early,Red_Abandoned,Red_Failed,Red_Duplicate}.cfg",
        tiers: &[Tier::Contract],
        bound_by: CASES,
    },
];
