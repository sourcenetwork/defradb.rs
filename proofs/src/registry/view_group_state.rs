use super::{Axis::*, Property, Tier::*};

pub(super) const CRATES: &str = "db, storage, views (#3647)";

pub(super) const PROPERTIES: &[Property] = &[
    Property {
        family: "View group state",
        name: "SplitExact / EntryExact",
        axis: Tla,
        anchor: "crates/database/views/src/single/page.rs write_single_page; crates/database/views/src/single/winner.rs serve_winner; crates/engine/storage/src/backends/regolith/merge/mod.rs DefraMergeOperator",
        model_ref: "MC_ViewGroupState_{Green,Green_Generations,Green_DeepGroup,Red_CounterOutsideTxn,Red_EquivalentCountedSplit,Red_EntryNoDecrement,Red_EntryBlindDecrement,Red_UnvalidatedHeadRead}.cfg",
        tiers: &[Boundary],
        bound_by: "",
    },
    Property {
        family: "View group state",
        name: "PositionsExact / ServesRuleWinner",
        axis: Tla,
        anchor: "crates/database/views/src/single/winner.rs serve_winner, choose_head; crates/database/views/src/position_read.rs PositionPages; crates/building-blocks/crdt/src/field/lww.rs LwwField",
        model_ref: "MC_ViewGroupState_{Green,Green_Generations,Green_DeepGroup,Red_StringCidOrder,Red_LoserPositionsKept}.cfg",
        tiers: &[Boundary],
        bound_by: "",
    },
    Property {
        family: "View group state",
        name: "RebuildNeverStuck: a rebuild that computes the output of a version other than the one served keeps the group's versions and goes on",
        axis: Tla,
        anchor: "crates/database/views/src/single/page.rs write_single_page",
        model_ref: "MC_ViewGroupState_{Green_LosingMatch,Red_LosingMatchFails}.cfg",
        tiers: &[Boundary],
        bound_by: "",
    },
    Property {
        family: "View group state",
        name: "SweptHoldsNothing",
        axis: Tla,
        anchor: "crates/database/db/src/view/paged.rs DB::view_output",
        model_ref: "MC_ViewGroupState_{Green,Green_Generations,Green_DeepGroup,Red_UnvalidatedGenerationRead}.cfg",
        tiers: &[Boundary],
        bound_by: "",
    },
];
