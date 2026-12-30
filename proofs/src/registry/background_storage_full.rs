use super::{Axis, Property, Tier};

pub(super) const CRATES: &str = "storage";
const ANCHOR: &str =
    "crates/engine/storage/src/corekv/errors.rs Error::from, Error::is_storage_full";
const CASES: &str = "crates/engine/storage/src/backends/regolith/transaction.rs background_refusals_retain_io_facts";

pub(super) const PROPERTIES: &[Property] = &[
    Property {
        family: "BackgroundStorageFull",
        name: "full / other / context",
        axis: Axis::Lean,
        anchor: ANCHOR,
        model_ref: "BackgroundStorageFull.full / BackgroundStorageFull.other / BackgroundStorageFull.context",
        tiers: &[Tier::Contract],
        bound_by: CASES,
    },
    Property {
        family: "BackgroundStorageFull",
        name: "INV_Failure",
        axis: Axis::Tla,
        anchor: ANCHOR,
        model_ref: "MC_BackgroundStorageFull_{Green,Red_Erase,Red_Context,Red_Retry,Red_Uncertain,Red_Text}.cfg",
        tiers: &[Tier::Contract],
        bound_by: CASES,
    },
];
