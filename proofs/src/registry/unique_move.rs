use super::{Axis, Property, Tier};

pub(super) const CRATES: &str = "storage";
const ANCHOR: &str =
    "crates/engine/storage/src/index/unique.rs UniqueIndex::update / UniqueIndex::remove_entry";
const CASES: &str = "crates/engine/storage/src/index/tests.rs a_unique_move_preserves_another_documents_entry / a_unique_move_removes_only_the_writers_null_entry";

pub(super) const PROPERTIES: &[Property] = &[
    Property {
        family: "Unique index moves",
        name: "preserved / released / refused",
        axis: Axis::Lean,
        anchor: ANCHOR,
        model_ref: "UniqueMove.preserved / UniqueMove.released / UniqueMove.refused",
        tiers: &[Tier::Contract],
        bound_by: CASES,
    },
    Property {
        family: "Unique index moves",
        name: "INV_Move",
        axis: Axis::Tla,
        anchor: ANCHOR,
        model_ref: "MC_UniqueMove_{Green,Red_Erase,Red_Early,Red_Steal,Red_Nulls}.cfg",
        tiers: &[Tier::Contract],
        bound_by: CASES,
    },
];
