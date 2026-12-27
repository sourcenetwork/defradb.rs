use super::{Axis::*, Property, Tier::*};

/// The crates this family's models cover.
pub(super) const CRATES: &str = "defra-core, db, defra-http";

// `BlobRangeHttp.lean` starts after the header was read: which header texts are
// refused is pinned by the parser's own tests. How a range finds its pieces is
// `Piece range`, and bringing a missing piece is the peer fetch's own model. One
// request reads its steps one after another, so there is no ordering to model.
pub(super) const PROPERTIES: &[Property] = &[
    Property {
        // A client trusts the first and last byte and the length it is told
        // before the bytes arrive, and a wrong one breaks the response.
        family: "Blob range over HTTP",
        name: "a_part_is_inside_the_value / the_promised_length_is_sent / a_part_sends_the_bytes_it_names / every_byte_asked_for_is_sent / a_suffix_is_the_end — an answer names only bytes the value has, sends as many as it promises, and leaves out no byte that was asked for and exists",
        axis: Lean,
        anchor: "crates/foundation/defra-core/src/blob_range.rs RangeAsk, RangeAnswer, resolve_range; crates/surfaces/http/src/handlers/blob_read.rs get_blob",
        model_ref: "BlobRangeHttp.a_part_is_inside_the_value / the_promised_length_is_sent / a_part_sends_the_bytes_it_names / every_byte_asked_for_is_sent / a_suffix_is_the_end / neg_without_the_end (lake build)",
        tiers: &[Boundary],
        bound_by: "crates/foundation/defra-core/src/blob_range.rs a_range_over_a_value_is_served_or_refused; crates/surfaces/http/tests/blob_read.rs a_range_answers_206_with_those_bytes, a_suffix_answers_the_end",
    },
    Property {
        // A refusal must mean the value has no byte to give, and an empty value
        // has no byte a range could name.
        family: "Blob range over HTTP",
        name: "refused_only_past_the_end / the_empty_value_is_sent_whole — a range is refused only when it starts at or after the value's end, and the empty value answers every range whole",
        axis: Lean,
        anchor: "crates/foundation/defra-core/src/blob_range.rs parse_range, resolve_range, unsatisfiable_message; crates/surfaces/http/src/handlers/blob_read.rs get_blob",
        model_ref: "BlobRangeHttp.refused_only_past_the_end / the_empty_value_is_sent_whole / neg_a_suffix_of_nothing (lake build)",
        tiers: &[Boundary],
        bound_by: "crates/foundation/defra-core/src/blob_range.rs the_empty_value_answers_every_range_whole, a_bytes_range_that_cannot_be_read_is_refused_with_its_header; crates/surfaces/http/tests/blob_read.rs a_range_past_the_end_answers_416, an_empty_value_answers_200_to_every_range",
    },
    Property {
        // The body is read in steps so the node never holds the value.
        family: "Blob range over HTTP",
        name: "the_steps_join_to_the_range / a_part_in_steps_is_the_part — the steps of an answer join to exactly the range, with no byte twice and none skipped",
        axis: Lean,
        anchor: "crates/surfaces/http/src/handlers/blob_read.rs body_of; crates/database/db/src/read/blob_reader.rs BlobReader, BlobReader::read",
        model_ref: "BlobRangeHttp.the_steps_join_to_the_range / a_part_in_steps_is_the_part (lake build)",
        tiers: &[Boundary],
        bound_by: "crates/surfaces/http/tests/blob_read.rs the_whole_value_answers_200_without_a_content_range, a_body_that_loses_a_piece_ends_short; crates/database/db/tests/write/blob_reader.rs a_reader_answers_any_range_of_a_cut_value",
    },
];
