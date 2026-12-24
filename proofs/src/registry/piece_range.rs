use super::{Axis::*, Property, Tier::*};

/// The crates this family's models cover.
pub(super) const CRATES: &str = "storage";

// What a piece's bytes are, how it is laid out and how a store keeps it are not
// modeled here: that is `Piece layout`, and the list whose offsets cut the value
// is `Piece list`. What is modeled, in `PieceRange.lean`, is the walk a range
// read makes over the pieces the list names: which pieces it reads, how much of
// the first and last it keeps, in what order, and what the bytes join to. The
// walk is one thread folding over the store with no concurrency, ordering or
// retry of its own — the store's own model carries those — so the range reader
// has no TLA+ model and Lean proves its arithmetic. The seekable reader is the
// same fold at a moving position: its `size`, its seek and its read are the
// range read's own `size`, `chunks` and clamp, pinned by the crate's tests.
pub(super) const PROPERTIES: &[Property] = &[
    Property {
        // A range read trusts the list to say which pieces hold the bytes, so
        // the model's region over a layout of lengths must be the region the
        // crate's list names over the same lengths, with the first piece's kept
        // bytes starting at the offset asked for and the last piece's stopping
        // where the range stops.
        family: "Piece range",
        name: "region_lens / region_entries / range_end_is_absolute — the region the model names over a value's piece lengths is the region `Offsets::range` names over the same list, the first piece of a range starts its kept bytes at the offset asked for, and the last piece stops where the range stops, clamped to the value's end",
        axis: Lean,
        anchor: "crates/engine/storage/src/stores/piece_range.rs ValueRange::chunks, ValueRange::size, RangeChunks::next; crates/foundation/pieces/src/offset.rs Offsets::range, Offsets::locate; crates/foundation/pieces/src/list.rs PieceList::range, PieceList::total_len, PieceList::locate, Region",
        model_ref: "PieceRange.region_lens / region_entries / range_end_is_absolute (lake build)",
        tiers: &[Boundary],
        bound_by: "crates/engine/storage/src/stores/piece_range_tests.rs a_range_inside_one_piece_reads_that_piece_only, a_range_ending_at_the_value_end_is_served_and_past_it_refused",
    },
    Property {
        // A range inside one piece must read that piece and no other, and a
        // range across several must read each of them once in list order: the
        // model states both over the region, and the crate's tests hold the
        // walk to it through the keys the read's transaction asks for.
        family: "Piece range",
        name: "read_pieces_exact / read_pieces_ordered / walk_indices_range — the pieces a range read covers are exactly the pieces under it, each named by one index, they are read in list order, and the reader's indexed walk over those indices reads the same bytes as the walk over the pieces from the region's first piece on, so a range inside one piece reads that piece and no other",
        axis: Lean,
        anchor: "crates/engine/storage/src/stores/piece_range.rs RangeChunks, RangeChunks::next, ValueRange::chunks; crates/engine/storage/src/stores/piece_store.rs PieceStore::read_range; crates/foundation/pieces/src/list.rs Region",
        model_ref: "PieceRange.read_pieces_exact / read_pieces_ordered / walk_indices_range (lake build)",
        tiers: &[Boundary],
        bound_by: "crates/engine/storage/src/stores/piece_range_tests.rs a_range_inside_one_piece_reads_that_piece_only, a_range_across_three_pieces_stitches_in_order, a_range_between_a_whole_piece_and_a_split_one_reads_both",
    },
    Property {
        // The one thing a range read must never do is drop a byte of the range
        // or hand one over twice, and what it hands back must be the value's own
        // bytes over the range asked for — clamped at the value's end, where a
        // range that runs past it stops.
        family: "Piece range",
        name: "walk_is_slice / stitched_is_taken — the pieces under a range, walked in list order and keeping `skip` bytes of the first and `keep` of the last, join to exactly the value's bytes over the range asked for: none outside it, none dropped and none repeated, and a range that runs past the value's end stops at it",
        axis: Lean,
        anchor: "crates/engine/storage/src/stores/piece_range.rs ValueRange::read, ValueRange::chunks, RangeChunks::next, ValueRange::size; crates/engine/storage/src/stores/piece_store.rs PieceStore::read_range, spanned; crates/foundation/pieces/src/list.rs Region",
        model_ref: "PieceRange.walk_is_slice / stitched_is_taken (lake build)",
        tiers: &[Boundary],
        bound_by: "crates/engine/storage/src/stores/piece_range_tests.rs a_range_across_three_pieces_stitches_in_order, a_range_between_a_whole_piece_and_a_split_one_reads_both, a_range_ending_at_the_value_end_is_served_and_past_it_refused, a_whole_value_reads_start_to_end_in_order, a_repeated_range_read_returns_the_same_bytes_and_writes_nothing",
    },
];
