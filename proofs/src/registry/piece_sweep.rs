use super::{Axis::*, Property, Tier::*};

/// The crates this family's models cover.
pub(super) const CRATES: &str = "db, storage";

// The boundary: one piece stands for all, a list is one key, and a version is
// one record. A transaction is a look and a commit that the engine refuses when
// what it read changed. What a piece's bytes are is `Piece store`.
pub(super) const PROPERTIES: &[Property] = &[Property {
    // A sweep beside writers that count on pieces no version names yet: they
    // hold what they put and what they find, and the sweep deletes only what
    // nothing names and no running writer holds.
    family: "Piece sweep",
    name: "KeptVersionsRead / KeptPiecesCounted / AllIsRemoved — a kept version never loses its list or a piece, its pieces stay counted as used, and once no version is kept and every writer has ended all of it is removed",
    axis: Tla,
    anchor: "crates/database/db/src/write/piece_sweep.rs DB::sweep_list, DB::sweep_piece, DB::list_is_used, DB::is_held, DB::stale; crates/engine/storage/src/stores/piece_store.rs PieceStore::write_cut, PieceStore::list_put, PieceStore::hold_list; crates/engine/storage/src/stores/piece_holds.rs PieceWriters::runs",
    model_ref: "MC_PieceSweep_{Green,Red_HoldLate,Red_CountBeforeHold,Red_BlindDelete,Red_AliveFirst,Red_DeadHoldsCount}.cfg",
    tiers: &[Boundary],
    bound_by: "crates/database/db/tests/write/blob_sweep.rs a_dropped_value_goes_whole_and_only_once, a_replaced_value_goes_once_its_version_is_pruned, sweeps_beside_writers_of_the_same_value_lose_nothing; crates/database/db/tests/write/blob_hold.rs a_create_holds_its_pieces_until_its_transaction_commits",
}];
