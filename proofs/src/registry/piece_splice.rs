use super::{Axis::*, Property, Tier::*};

/// The crates this family's models cover.
pub(super) const CRATES: &str = "pieces";

// The cutter's own streaming and its sizes are not modeled here: what is
// modeled, in `PieceSplice.lean`, is the cut by content as a recursive rule on
// the whole stream, and how a splice keeps the old pieces that end at least
// two bytes before the change and cuts from there on, so the spliced list is
// the cut of the whole new value. The splice is one thread with no concurrency,
// ordering or retry of its own, so it has no TLA+ model and Lean proves its
// equations.
pub(super) const PROPERTIES: &[Property] = &[
    Property {
        // A piece whose end is settled by its own bytes and the two after it
        // closes at the same length in any stream that agrees with those bytes,
        // so an old piece at least two bytes before the change is still a piece
        // of the new value and the cut goes on from it as it did before, and the
        // pieces of a cut joined in order are the stream itself.
        family: "Piece splice",
        name: "a_piece_far_from_the_change_stays / kept_pieces_stay / cut_joins — a piece of a cut ends at a length its first `n + 2` bytes decide, a piece ending at least two bytes before the change is still a piece of the new value at the same length so the cut goes on from it as it did before, and the pieces of a cut joined in order are the stream itself",
        axis: Lean,
        anchor: "crates/foundation/pieces/src/splice.rs PieceSplice::new, PieceSplice::wants, PieceSplice::feed, PieceSplice::finish, LOOKAHEAD; crates/foundation/pieces/src/cutter/mod.rs PieceCutter::cut, PieceCutter::push, PieceCutter::scan",
        model_ref: "PieceSplice.a_piece_far_from_the_change_stays / kept_pieces_stay / cut_joins (lake build)",
        tiers: &[Boundary],
        bound_by: "crates/foundation/pieces/tests/splice.rs a_write_in_the_middle_gives_the_cut_of_the_whole, an_append_cuts_the_old_last_piece_again",
    },
    Property {
        // The pieces after a prefix of the old cut are the cut of the stream
        // from the boundary the new bytes no longer reach, so the splice's
        // answer — the kept pieces, then the pieces the cutter closed while the
        // bytes still came from the change, then the old pieces from that
        // boundary — is the cut of the whole new value.
        family: "Piece splice",
        name: "cut_from_a_boundary / splice_is_the_cut — the pieces after a prefix of a cut are the cut of the stream from that prefix's length on, and the splice's answer, the kept pieces then the pieces the cutter closed before it found its footing then the old pieces from the first boundary the new bytes no longer reach, is the cut of the whole new value",
        axis: Lean,
        anchor: "crates/foundation/pieces/src/splice.rs PieceSplice::new, PieceSplice::rest, PieceSplice::push, PieceSplice::finish, PieceSplice::wants; crates/foundation/pieces/src/cutter/mod.rs PieceCutter::cut, PieceCutter::scan",
        model_ref: "PieceSplice.cut_from_a_boundary / splice_is_the_cut (lake build)",
        tiers: &[Boundary],
        bound_by: "crates/foundation/pieces/tests/splice.rs an_insert_and_a_removal_give_the_cut_of_the_whole, a_value_cut_short_keeps_every_piece_before_the_end",
    },
    Property {
        // The cutter needs two bytes after a piece before it closes the piece, so a
        // piece one byte before the change may close elsewhere.
        family: "Piece splice",
        name: "neg_one_byte_is_too_few — for a rule that waits for two bytes after a piece, keeping an old piece that ends one byte before the change gives a different list than the cut of the whole new value, so `LOOKAHEAD` is two bytes",
        axis: Lean,
        anchor: "crates/foundation/pieces/src/splice.rs PieceSplice::new, LOOKAHEAD; crates/foundation/pieces/src/cutter/mod.rs PieceCutter::scan",
        model_ref: "PieceSplice.neg_one_byte_is_too_few (lake build)",
        tiers: &[Boundary],
        bound_by: "crates/foundation/pieces/tests/splice.rs a_write_in_the_middle_gives_the_cut_of_the_whole, an_append_cuts_the_old_last_piece_again",
    },
];
