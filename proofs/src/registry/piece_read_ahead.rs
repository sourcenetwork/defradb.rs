use super::{Axis::*, Property, Tier::*};

/// The crates this family's models cover.
pub(super) const CRATES: &str = "db";

// The boundary: pieces are numbers and a group of fetches is one piece. What a
// piece's bytes are is `Piece layout`, and how one fetch finds a peer, shares
// its request and ends with its read is `Piece fetch`.
pub(super) const PROPERTIES: &[Property] = &[Property {
    // What an open reader keeps on its way ahead of the program: its window
    // moves on with every read, asks once for each piece, and is dropped when
    // the program jumps out of it.
    family: "Piece read-ahead",
    name: "NothingLeftBehind / NothingAskedTwice / AheadIsBounded / WindowReachesAhead / WindowIsCovered — no fetch goes on for a place the program jumped away from, no piece on its way is asked for again, no more pieces are on their way than the reader looks ahead, the window reaches that far after every read, and each of its pieces is here, coming or known to have failed",
    axis: Tla,
    anchor: "crates/database/db/src/read/blob_seek.rs BlobSeekReader",
    model_ref: "MC_PieceReadAhead_{Green,Red_KeepOnSeek,Red_AskAgain,Red_StopLooking}.cfg",
    tiers: &[Boundary],
    bound_by: "crates/database/db/tests/write/blob_seek.rs a_read_leaves_the_pieces_ahead_of_it_local, a_seek_away_ends_the_fetches_ahead_and_a_near_one_keeps_them, a_dropped_reader_ends_its_fetches",
}];
