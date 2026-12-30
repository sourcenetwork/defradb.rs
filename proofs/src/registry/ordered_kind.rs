use super::{Axis, Property, Tier};

pub(super) const CRATES: &str = "storage";
const ANCHOR: &str = "crates/engine/storage/src/index/simple.rs SimpleIndex::try_new / crates/engine/storage/src/index/unique.rs UniqueIndex::try_new";
const CASES: &str = "crates/database/db/tests/index/ordered_kind.rs ordered_dispatch_keeps_the_effective_flag_and_runtime_metadata / crates/engine/storage/src/index/tests.rs ordered_constructors_reject_only_the_incompatible_uniqueness";

pub(super) const PROPERTIES: &[Property] = &[
    Property {
        family: "Ordered index construction",
        name: "agrees / rejects",
        axis: Axis::Lean,
        anchor: ANCHOR,
        model_ref: "OrderedKind.agrees / OrderedKind.rejects",
        tiers: &[Tier::Contract],
        bound_by: CASES,
    },
    Property {
        family: "Ordered index construction",
        name: "INV_Choice",
        axis: Axis::Tla,
        anchor: ANCHOR,
        model_ref:
            "MC_OrderedKind_{Green,Red_Dispatch,Red_Stale,Red_Both,Red_Report,Red_Clear}.cfg",
        tiers: &[Tier::Contract],
        bound_by: CASES,
    },
];
