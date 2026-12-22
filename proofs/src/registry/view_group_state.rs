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
        name: "SweptHoldsNothing",
        axis: Tla,
        anchor: "crates/database/db/src/view/ops.rs DB::build_view_cache",
        model_ref: "MC_ViewGroupState_{Green,Green_Generations,Green_DeepGroup,Red_UnvalidatedGenerationRead}.cfg",
        tiers: &[Boundary],
        bound_by: "",
    },
];
