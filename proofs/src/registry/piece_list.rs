use super::{Axis::*, Property, Tier::*};

/// The crates this family's models cover.
pub(super) const CRATES: &str = "pieces";

// What a cut does byte by byte is not modeled: the gear table and the mask are
// constants, so which byte ends a piece is pinned by
// `crates/foundation/pieces/tests/crosscheck.rs` (the pieces are the reference
// FastCDC's, byte for byte) and by `crates/foundation/pieces/tests/golden.rs`
// (the released cut of the sample values, whatever build or stream split
// produces it). What is modeled, in `PieceCutting.tla`, is the cutter around
// that rule: the boundaries are a fact about the value (`Bounds`), and the model
// says the slicing cannot move one, that every closed piece is handed over at
// once, and that the pieces rebuild the value however it was sliced. The list
// the cut feeds — its bytes, its root, and where each byte falls — is what
// `PieceList.lean` proves. The CBOR byte layout itself — the one-letter keys,
// their canonical order, the integer widths and the byte strings — is modeled in
// that file's section 8, where the writer and the reader are `natWire`,
// `encodeBytes` and `decodeBytes`, and is pinned beside it by
// `crates/foundation/pieces/tests/golden/v1.txt` and by the byte-level
// assertions in `crates/foundation/pieces/tests/list.rs`.
pub(super) const PROPERTIES: &[Property] = &[
    Property {
        // The list is the wire format nodes exchange before any piece, so its
        // round trip is pinned twice: the Lean model over the bytes, and the
        // crate's own tests over `Entry`, `CutSpec` and `PieceList`. Neither
        // tier is claimed: the model states a byte list's encoding, not the
        // crate's Rust terms, so no conformance test compares the two.
        family: "Piece list",
        name: "spec_survives_decode / decode_encode / encode_injective / decode_trailing — a list reads back as the spec and the entries it was written from, so a reader re-cuts what the writer cut; two byte-equal lists hold one spec and one set of pieces; and a byte past the item is refused rather than read as another",
        axis: Lean,
        anchor: "crates/foundation/pieces/src/list.rs PieceList::encode, PieceList::decode, Entry::new, VERSION; crates/foundation/pieces/src/cutter/spec.rs CutSpec, CutSpec::cutter",
        model_ref: "PieceList.spec_survives_decode / decode_encode / encode_injective / decode_trailing (lake build)",
        tiers: &[Boundary],
        bound_by: "crates/foundation/pieces/tests/list.rs a_list_reads_back_as_the_list_it_was_written_from, a_list_of_a_cut_value_reads_back_as_the_value_it_covers, bytes_that_end_inside_a_list_are_refused, a_list_is_refused_unless_its_bytes_are_the_canonical_encoding, an_empty_list_is_a_map_of_one_spec_and_no_entry, a_list_of_one_piece_is_the_spec_and_one_hash_and_length, a_list_naming_an_unknown_cutter_reads_and_says_so",
    },
    Property {
        // A list travels as bytes, so a root names a list only if the bytes are
        // the list's own: the writer here is the CBOR map the crate writes, key
        // by key and width by width, and the reader re-writes what it read and
        // refuses anything else, as `Error::NotCanonical` does.
        family: "Piece list",
        name: "encodeBytes / decodeBytes_encodeBytes / decodeBytes_canonical / encodeBytes_injective — a list's own bytes are the only bytes that read as it, so one root names one cut of one value, and the entry a list writes is 36, 37, 38 or 40 bytes by how long the piece is",
        axis: Lean,
        anchor: "crates/foundation/pieces/src/list.rs PieceList::encode, PieceList::decode; crates/foundation/pieces/src/cutter/spec.rs CutSpecWire",
        model_ref: "PieceList.Cbor.decodeBytes_encodeBytes / decodeBytes_canonical / encodeBytes_injective / decodeBytes_refuses_nonAscii / textRead_refuses_nonAscii / entryWire_sizes / chars_utf8Bytes (lake build)",
        tiers: &[Boundary],
        bound_by: "crates/foundation/pieces/tests/list.rs an_empty_list_is_a_map_of_one_spec_and_no_entry, a_list_of_one_piece_is_the_spec_and_one_hash_and_length, a_list_is_the_dag_cbor_map_its_requirements_state, a_list_is_refused_unless_its_bytes_are_the_canonical_encoding, an_entry_is_36_37_38_or_40_bytes_by_how_long_the_piece_is, a_cutter_name_is_written_as_its_utf8_bytes_not_its_characters",
    },
    Property {
        // The root is the only thing two nodes exchange to agree on a value, so
        // it is worth nothing unless one root names one list. That holds given
        // a digest that does not collide, which the model takes as a hypothesis
        // and `neg_constant_digest_collides` shows is load-bearing.
        family: "Piece list",
        name: "root_commits / root_same / neg_constant_digest_collides — a digest that does not collide makes one root name one list and one cut, the same list always has the same root, and a constant digest commits to nothing",
        axis: Lean,
        anchor: "crates/foundation/pieces/src/list.rs PieceList::root, PieceList::encode; crates/foundation/pieces/src/cutter/spec.rs CutSpec; crates/foundation/pieces/src/hash.rs ListRoot::of",
        model_ref: "PieceList.root_commits / neg_constant_digest_collides (lake build)",
        tiers: &[Boundary],
        bound_by: "crates/foundation/pieces/tests/list.rs the_root_is_the_hash_of_the_lists_own_bytes, the_root_is_the_same_however_the_list_was_built, two_different_split_of_the_same_bytes_have_two_roots, two_cuts_of_the_same_bytes_have_two_roots, a_list_that_reads_back_keeps_the_root_the_value_was_released_at",
    },
    Property {
        // A reader asks by offset or by range and trusts the answer, so every
        // byte must fall in exactly one piece and a range must name no piece
        // outside the bytes it asks for. The model's walk is the arithmetic
        // answer; `Offsets::locate` is the binary search for it, and the offset
        // tests hold the two together over every offset of a cut value.
        family: "Piece list",
        name: "locate_iff / locate_inside / region_some_iff / region_first_le_last / region_inside — every byte of a value is in exactly one piece and only those bytes are, a byte's offset inside its piece holds it, and a range names its end pieces in order and keeps no more of either than the range covers",
        axis: Lean,
        anchor: "crates/foundation/pieces/src/offset.rs Offsets::locate, Offsets::range, Offsets::push; crates/foundation/pieces/src/list.rs PieceList::locate, PieceList::range, Region",
        model_ref: "PieceList.locate_iff / locate_inside / locate_absolute / region_some_iff / region_inside (lake build)",
        tiers: &[Boundary],
        bound_by: "crates/foundation/pieces/tests/offset.rs a_byte_is_in_the_piece_that_holds_it, a_range_lies_in_the_pieces_it_covers_and_no_others, every_byte_of_a_value_is_in_exactly_one_piece_and_one_range, offsets_of_the_pieces_a_list_holds_are_the_offsets_the_list_reports, a_lookup_over_a_cut_value_adds_up_the_pieces_before_it, a_range_of_a_value_is_the_pieces_the_cut_made",
    },
    Property {
        // A slice arrives in whatever sizes the caller holds, so the one thing
        // the cutter must never do is lose a byte or hand one over twice. The
        // model's `Bounds` is the value's own boundary set, which no slicing can
        // move; `crosscheck.rs` holds that set to the reference FastCDC's.
        family: "Piece list",
        name: "INV_PiecesCover / INV_DoneIsTheCut — what the cutter has handed over plus what it still holds is exactly the bytes it has taken, and a finished stream's pieces rebuild the value",
        axis: Tla,
        anchor: "crates/foundation/pieces/src/cutter/mod.rs PieceCutter::push, PieceCutter::finish, PieceCutter::emit; crates/foundation/pieces/src/writer.rs PieceWriter::write, PieceWriter::finish",
        model_ref: "MC_PieceCutting_Green.cfg",
        tiers: &[Behavioral],
        bound_by: "crates/foundation/pieces/tests/cut.rs the_pieces_cover_the_value_exactly, one_write_emits_every_piece_its_bytes_close, a_writer_hands_every_closed_piece_to_its_sink_before_a_write_returns, an_empty_value_has_no_piece",
    },
    Property {
        // `push` drains until nothing more closes, so a caller that hands over a
        // slice holding two boundaries gets both pieces back from that one call.
        // With the drain-all switch off the model closes only the first and
        // keeps the second until the next slice happens to come, which is the
        // RED config.
        family: "Piece list",
        name: "INV_NothingClosedWaits — a piece whose last byte has already arrived is handed over in that same call, not held back until the next slice",
        axis: Tla,
        anchor: "crates/foundation/pieces/src/cutter/mod.rs PieceCutter::push, PieceCutter::emit; crates/foundation/pieces/src/writer.rs PieceWriter::write",
        model_ref: "MC_PieceCutting_{Green,Red_OnePerWrite}.cfg",
        tiers: &[Behavioral],
        bound_by: "crates/foundation/pieces/tests/cut.rs one_write_emits_every_piece_its_bytes_close, a_writer_hands_every_closed_piece_to_its_sink_before_a_write_returns",
    },
    Property {
        // The scanner walks the held bytes and never looks at how many arrived
        // per call, so the cut is the value's. The model's slice-end disjunct is
        // what a cutter would do if it did look, and the RED config shows it
        // cutting the same value two ways.
        family: "Piece list",
        name: "INV_WrittenIsTheCut — the pieces are the cut the whole value alone decides, whatever slices the bytes arrived in",
        axis: Tla,
        anchor: "crates/foundation/pieces/src/cutter/mod.rs PieceCutter::push, PieceCutter::scan; crates/foundation/pieces/src/writer.rs PieceWriter::write",
        model_ref: "MC_PieceCutting_{Green,Red_SliceBoundary}.cfg",
        tiers: &[Behavioral],
        bound_by: "crates/foundation/pieces/tests/cut.rs the_cut_does_not_depend_on_the_slices, the_cut_does_not_depend_on_random_slices, one_write_emits_every_piece_its_bytes_close, the_default_cut_matches_the_small_sizes_cut_in_kind",
    },
    Property {
        // The buffer is drained as it fills and a piece is closed at the maximum
        // size whether a boundary came or not, so the held bytes never run past
        // one piece — the reason a big value costs one piece of memory, not all
        // of it.
        family: "Piece list",
        name: "INV_HoldsAtMostMax — the cutter holds at most one maximum-size piece, however many bytes a slice carries",
        axis: Tla,
        anchor: "crates/foundation/pieces/src/cutter/mod.rs PieceCutter::push, PieceCutter::held; crates/foundation/pieces/src/cutter/sizes.rs PieceSizes::max",
        model_ref: "MC_PieceCutting_Green.cfg",
        tiers: &[Behavioral],
        bound_by: "crates/foundation/pieces/tests/cut.rs the_cutter_holds_no_more_than_a_piece; crates/foundation/pieces/tests/emit_alloc.rs a_piece_is_given_its_own_bytes_not_a_maximum_sized_buffer, one_write_does_not_hold_the_whole_value; crates/foundation/pieces/tests/writer.rs a_sink_error_inside_one_write_stops_the_chunks_after_it",
    },
];
