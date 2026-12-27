use super::{Axis::*, Property, Tier::*};

/// The crates this family's models cover.
pub(super) const CRATES: &str = "storage";

// What a piece's key is, and how the blockstore and the datastore behind it
// answer a read, are not modeled here: the model covers the byte layout of one
// stored value and how a split piece's parts tile it. The BLAKE3 digest and the
// CID bytes a piece is keyed by are pinned by `piece_layout_tests.rs
// a_piece_is_keyed_by_a_blake3_raw_cid`, and no CBOR shape is pinned at all.
pub(super) const PROPERTIES: &[Property] = &[
    Property {
        // Pieces share commits, so a stop between two of them must not leave a
        // list that names a piece nobody stored.
        family: "Piece layout",
        name: "ListNamesStoredPieces / CommitIsBounded / FewCommits — a value's list is stored after its last pieces or with them, whatever commit the machine stops after, a commit carries a bounded part of the value and its list, and pieces that fit together share one",
        axis: Tla,
        anchor: "crates/engine/storage/src/stores/piece_store.rs PieceStore::write_cut, PutCut, COMMIT_BYTES; crates/database/db/src/write/blob_writer.rs BlobWriter::store_closed, BlobWriter::end; crates/database/db/src/write/blob_cut.rs cut",
        model_ref: "MC_PieceCut_{Green,Red_*}.cfg",
        tiers: &[Boundary],
        bound_by: "crates/engine/storage/src/stores/piece_store_tests.rs a_cut_value_and_its_list_are_stored_together; crates/database/db/tests/write/blob_cut.rs a_cut_value_costs_one_commit_a_mebibyte",
    },
    Property {
        // A reader is handed the bytes under a piece key and must know whether
        // they are a piece or a description of one, and a node that reads back a
        // piece other than the one written hands a caller wrong bytes. The model
        // states both round trips over the bytes, and the crate's own tests pin
        // them to `encode_whole` and `Header::encode` at the byte level.
        family: "Piece layout",
        name: "decodeWhole_encodeWhole / decode_encode_whole / whole_past_the_cap_refused / encodeWhole_injective / decodeHeader_headerBytes / headerChecks_of_split — a whole piece and a split piece's header each read back as the piece and the two numbers they were written from, a piece past the cap is refused rather than read, and two pieces stored as the same bytes are the same piece",
        axis: Lean,
        anchor: "crates/engine/storage/src/stores/piece_layout.rs encode_whole, decode_whole, Header::encode, decode_header, fits_whole, VERSION, TAG_LEN, CAP",
        model_ref: "PieceLayout.decodeWhole_encodeWhole / decode_encode_whole / decodeHeader_headerBytes (lake build)",
        tiers: &[Boundary],
        bound_by: "crates/engine/storage/src/stores/piece_layout_tests.rs a_header_round_trips, a_stored_value_never_exceeds_the_cap, a_whole_value_past_the_cap_is_refused",
    },
    Property {
        // A small piece of a value must never become a description of a split
        // one, and a header must never be handed back as a piece's own bytes —
        // even when the piece's own bytes happen to start with a header's. The
        // two tags are what tell them apart, which is why the model proves the
        // two readers refuse each other's bytes outright.
        family: "Piece layout",
        name: "header_is_never_a_whole_piece / whole_piece_is_never_a_header / header_is_not_a_whole_piece — bytes tagged as a header are refused by the whole-piece reader and bytes tagged as a whole piece are refused by the header reader, so no header ever stands for a piece and no piece for a header",
        axis: Lean,
        anchor: "crates/engine/storage/src/stores/piece_layout.rs decode_whole, decode_header, encode_whole, Header::encode, WHOLE, HEADER; crates/engine/storage/src/stores/piece_layout.rs LayoutError::NotWhole, LayoutError::NotHeader",
        model_ref: "PieceLayout.header_is_never_a_whole_piece / whole_piece_is_never_a_header (lake build)",
        tiers: &[Boundary],
        bound_by: "crates/engine/storage/src/stores/piece_layout_tests.rs a_whole_value_and_a_header_are_never_the_same_bytes",
    },
    Property {
        // The part length is a constant of the format and never a node's
        // setting: two nodes that disagreed could not read each other's pieces.
        // The model states the constant and the cap, and the crate's own tests
        // pin them to the numbers a release ships.
        family: "Piece layout",
        name: "part_len_is_the_formats / cap_is_the_part_len / other_part_len_refused / header_past_the_ceiling_refused — the part length is a hundred and ninety-two kibibytes and the cap is the part length, a header naming another part length or a length past the four MiB ceiling is refused, and a header naming a length stored whole is refused because such a piece is stored whole",
        axis: Lean,
        anchor: "crates/engine/storage/src/stores/piece_layout.rs PART_LEN, CAP, MAX_PIECE_LEN, decode_header, LayoutError::PartLen, LayoutError::ZeroPartLen, LayoutError::TooBig, LayoutError::Whole; crates/foundation/pieces/src/cutter/sizes.rs MAX_SIZE_CEILING",
        model_ref: "PieceLayout.part_len_is_the_formats / cap_is_the_part_len / other_part_len_refused / header_of_a_whole_piece_refused (lake build)",
        tiers: &[Boundary],
        bound_by: "crates/engine/storage/src/stores/piece_layout_tests.rs the_layout_is_the_formats_not_a_nodes, a_header_is_refused_when_its_fields_are_not_this_formats, a_header_is_refused_when_it_names_nothing",
    },
    Property {
        // A reader asks by offset or by range and trusts the answer, so every
        // byte of a split piece must fall in exactly one part and the parts taken
        // in order must give the piece back. The model's walk is the arithmetic
        // answer; `parts_for_range` is the binary search for it, and the offset
        // tests hold the two together over every range of a value.
        family: "Piece layout",
        name: "part_count_pos / part_count_covers / part_count_tight / part_end_le_len / part_end_le_next_start / part_end_last / parts_reassemble / whole_piece_has_no_parts / part_past_the_count_is_empty — a nonzero piece has at least one part, no part holds a byte the piece does not have and no byte is in two parts, the last part ends at the piece's end, the parts taken in order are the piece, a piece stored whole has no parts at all, and an index past the parts a piece has is empty",
        axis: Lean,
        anchor: "crates/engine/storage/src/stores/piece_layout.rs part_count, Placement::part_bytes, Placement::slices_for_range, Placement::parts_for_range, Placement::Whole, place, place_at",
        model_ref: "PieceLayout.parts_reassemble / part_end_last / whole_piece_has_no_parts / part_past_the_count_is_empty (lake build)",
        tiers: &[Boundary],
        bound_by: "crates/engine/storage/src/stores/piece_layout_tests.rs the_parts_tile_the_value, a_part_holds_the_bytes_the_value_has_there, parts_for_range_agrees_with_a_brute_force_walk",
    },
    Property {
        // Two nodes must cut one piece at one size or neither can read the
        // other's parts, and the varint is what a header names them with: a
        // padded varint would name one piece with two byte strings, so a reader
        // could not tell two headers from one. The model proves the encoding is
        // injective and refuses the padded form; the crate's own tests pin the
        // bytes `push_leb128` writes and the refusals `read_leb128` gives.
        family: "Piece layout",
        name: "lebValue_pushLeb128 / readLeb128_pushLeb128 / padded_varint_refused / pushLeb128_injective — a varint reads back as the value it was written from, the shortest encoding of a value is the only one read, and a padded varint is refused rather than read as a second byte string for one number",
        axis: Lean,
        anchor: "crates/engine/storage/src/stores/piece_layout.rs push_leb128, read_leb128, LayoutError::VarintNotMinimal, LayoutError::Truncated",
        model_ref: "PieceLayout.readLeb128_pushLeb128 / padded_varint_refused / pushLeb128_injective (lake build)",
        tiers: &[Boundary],
        bound_by: "crates/engine/storage/src/stores/piece_layout_tests.rs a_header_round_trips, a_header_is_refused_when_it_names_nothing",
    },
    Property {
        // A piece is stored whole exactly when its own length fits the cap, the
        // tag bytes outside it; the crate's test walks the boundary.
        family: "Piece layout",
        name: "place_iff — a piece is placed whole under its piece key exactly when its own bytes fit the cap, which is the comparison `place` answers",
        axis: Lean,
        anchor: "crates/engine/storage/src/stores/piece_layout.rs place, place_at, fits_whole, Placement, CAP, TAG_LEN",
        model_ref: "PieceLayout.place_iff (lake build)",
        tiers: &[Boundary],
        bound_by: "crates/engine/storage/src/stores/piece_layout_tests.rs a_stored_value_never_exceeds_the_cap, the_layout_is_the_formats_not_a_nodes",
    },
    Property {
        // The bytes a read may trust are what a window over parts can promise:
        // a part names no piece, so a window checks that part's stored length
        // and nothing more, while a read holding every part checks the piece
        // itself. Publication is a commit boundary, so a header and its parts
        // land together or not at all, and a put past the longest piece is
        // refused where the caller can still learn it rather than written into
        // a shape no reader returns. Ranges and their tiling are the Lean side.
        family: "Piece layout",
        name: "WholeReadIsThePiece / SplitReadIsThePiece / WholeWindowIsThePiece / WindowChecksPartLen / APutIsReadable / RePutWritesNothing / RePutDamagedIsRefused / RePutDamagedHoldsEveryPart / RePutRebuildsMissing / PutWritesThePieceWhole — a read of a piece stored whole, and a read holding every part of a split piece, serve that piece or refuse it; a window never serves bytes out of a part whose stored length its header does not name, so the whole read and the range read agree about one store state; a put into a store holding none of the piece that hands back a hash names a piece a read returns, with a put past the longest piece the only one refused at the write; a second put of a piece the store holds writes nothing, a re-put over a damaged split piece writes nothing and leaves the damage (such a re-put only happens where the store still holds every part), and a re-put writes back a part the store lacks; and a put of a split piece never leaves a header naming a part the store does not hold",
        axis: Tla,
        anchor: "crates/engine/storage/src/stores/piece_store.rs PieceStore::new, PieceStore::put, PieceStore::put_verified, PieceStore::has, PieceStore::len, PieceStore::get, PieceStore::read_range, read_in, spanned, verify, PutPiece::run; crates/engine/storage/src/stores/piece_keys.rs piece_key, piece_part_key; crates/engine/storage/src/stores/piece_layout.rs place, Placement::from_header, Placement::parts_for_range, Placement::part_bytes, Placement::slices_for_range, MAX_PIECE_LEN, PART_LEN, CAP",
        model_ref: "MC_PieceStore_{Green,Red_NoVerifyWhole,Red_NoVerifyParts,Red_CheckPartLen,Red_WriteHuge,Red_NoHasFirst,Red_NoRefillMissing,Red_SplitNotAtomic,Red_DamagedRePutWrites}.cfg",
        tiers: &[Boundary],
        bound_by: "crates/engine/storage/src/stores/piece_store_tests.rs a_split_piece_read_whole_is_checked_against_its_name, bytes_under_a_piece_key_that_are_not_the_piece_are_refused, a_part_of_another_length_is_refused_by_both_reads, a_part_longer_than_its_header_names_is_refused_by_both_reads, a_re_put_writes_nothing, a_re_put_leaves_damage_and_writes_back_a_missing_part, a_piece_over_the_longest_piece_is_refused_at_the_put, two_puts_of_one_split_piece_both_commit, a_store_must_take_one_stored_part, a_capped_store_behind_the_wrapper_is_refused",
    },
];
