use super::{Axis::*, Property, Tier::*};

/// The crates this family's models cover.
pub(super) const CRATES: &str = "file-tree";

// The boundary: one transaction per move, and every machine gets every document
// in the end. Files and names are not in the model.
pub(super) const PROPERTIES: &[Property] = &[Property {
    family: "File tree moves",
    name: "INV_NothingVanishes / INV_SameDocumentsSameTree / INV_MovedWhereAsked / INV_NothingElseMoves — no folder that is not deleted vanishes from the tree, machines with the same documents show one tree, and a move changes the place of the moved folder and of nothing else",
    axis: Tla,
    anchor: "crates/entry-points/file-tree/src/moves.rs rename, refuse_into_itself, untangle, walk; crates/entry-points/file-tree/src/strays.rs strays, stray_of",
    model_ref: "MC_FileTreeMoves_{Green_Deletes,Green_Loops,Red_LoopsStay,Red_NoCheck,Red_NoPin,Red_OrphansStay,Red_PickLastArrived}.cfg",
    tiers: &[Boundary],
    bound_by: "crates/entry-points/file-tree/src/strays.rs lifting_its_strays_leaves_every_folder_reaching_the_top, a_ring_of_three_with_entries_below_shows_only_its_smallest_apart; crates/entry-points/file-tree/tests/moves.rs a_ring_shows_its_smallest_folder_apart, a_folder_of_a_ring_moves_within_what_is_shown, a_rename_in_place_moves_nothing_else, what_was_put_into_a_removed_folder_is_a_stray, a_folder_is_not_moved_into_itself",
}];
