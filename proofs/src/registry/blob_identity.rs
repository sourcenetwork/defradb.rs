use super::{Axis::*, Property, Tier::*};

/// The crates this family's models cover.
pub(super) const CRATES: &str = "defra-core, pieces, document, query";

// What the model does not cover: the BLAKE3 hash itself (`ValueId::of`), which
// is pinned by `crates/foundation/pieces/tests/` and the CID constants the
// `blob::identity` testo tests assert; the padded base64 text (`base64_encode`,
// `base64_decode`), pinned by `crates/building-blocks/document/tests/` and the
// `blob::read` testo tests; and the slice reads and cap refusals of
// `bytes(offset:, length:)`, which the model's `toJson` leaves out and the
// `blob::read` and `blob::value` testo tests pin.
pub(super) const PROPERTIES: &[Property] = &[
    Property {
        // The pair is what a document's identity commits to and what every
        // read answers, so no form a value is kept in may move it.
        family: "Blob identity",
        name: "same_value_iff_same_pair / one_value_whatever_the_form / identity_only_is_idempotent / identity_only_keeps_the_pair / is_empty_iff_size_zero — a Blob value is its `{hash, size}` identity alone, so inline, cut and identity-only copies of one value are one value with one pair, taking a value's identity alone leaves that pair untouched however often it is taken, and the value of no bytes is exactly the one of size zero",
        axis: Lean,
        anchor: "crates/foundation/defra-core/src/blob.rs BlobValue, BlobBody, BlobValue::inline, BlobValue::id, BlobValue::body, BlobValue::identity_only, BlobValue::size, BlobValue::is_empty; crates/foundation/pieces/src/value_id.rs ValueId, ValueId::of, ValueId::hash, ValueId::size, ValueId::is_empty, ValueId::to_cid",
        model_ref: "BlobIdentity.same_value_iff_same_pair / one_value_whatever_the_form / identity_only_is_idempotent / identity_only_keeps_the_pair / identity_only_keeps_the_size_and_id / is_empty_iff_size_zero (lake build)",
        tiers: &[Contract],
        bound_by: "tools/integration-test/tests/testo/blob/identity.rs the_same_bytes_in_two_fields_report_one_pair, five_bytes_read_back_as_their_blake3_hash_and_size, a_cut_value_reports_one_pair_however_it_was_cut; crates/foundation/defra-core/src/blob.rs cbor_round_trip_keeps_inline_bytes, cbor_round_trip_keeps_a_pieces_root, cbor_inline_is_a_hash_size_bytes_map, cbor_pieces_is_a_hash_size_pieces_map",
    },
    Property {
        // A block arrives from a peer with whatever bytes and identity it
        // claims, so the check that attaches them is the whole guard.
        family: "Blob identity",
        name: "with_body_holds_the_id / inline_bytes_hash_to_their_id / inline_is_accepted — a value built from an identity and a body keeps the identity it was given, inline bytes are accepted only when they have the identity's length and hash to it so no value stored inline claims one identity and holds another, and the value the node makes from bytes always passes that check",
        axis: Lean,
        anchor: "crates/foundation/defra-core/src/blob.rs BlobValue::with_body, BlobValue::inline, BlobValueError",
        model_ref: "BlobIdentity.with_body_holds_the_id / inline_bytes_hash_to_their_id / inline_is_accepted (lake build)",
        tiers: &[Contract],
        bound_by: "crates/foundation/defra-core/src/blob.rs a_decode_refuses_bytes_that_do_not_hash_to_the_value, a_decode_refuses_bytes_of_another_length, a_build_refuses_inline_bytes_of_another_identity",
    },
    Property {
        // Every read answers this object, so the entries a client compares
        // identities on, and the one entry that would carry bytes, are fixed
        // here.
        family: "Blob identity",
        name: "json_identity_is_the_pair / bytes_entry_iff_inline — two values of one identity answer the same identity entries whatever form their bytes are kept in, and the `bytes` entry is answered for an inline value alone so a client that did not ask for a value's form learns none of its bytes",
        axis: Lean,
        anchor: "crates/building-blocks/document/src/encoding.rs blob_to_json, base64_encode, base64_decode; crates/engine/query/src/document/mapping.rs BlobRead",
        model_ref: "BlobIdentity.json_identity_is_the_pair / bytes_entry_iff_inline (lake build)",
        tiers: &[Contract],
        bound_by: "crates/building-blocks/document/tests/integration/encoding_tests.rs a_blob_is_its_identity_and_the_base64_of_the_bytes_it_holds, a_blob_held_in_pieces_answers_its_identity_and_no_bytes; tools/integration-test/tests/testo/blob/value.rs a_blob_field_reads_back_as_its_hash_size_and_bytes, a_null_blob_reads_back_as_null; tools/integration-test/tests/testo/blob/read.rs bytes_alone_is_the_whole_value_in_padded_base64, a_long_value_reads_back_as_its_whole_base64_with_no_line_breaks",
    },
    Property {
        // A filter on a `Blob` field compares identities and nothing else, so
        // the comparands are the pair and the length is part of it.
        family: "Blob identity",
        name: "matches_iff_same_value / another_length_matches_nothing — a filter on a Blob field matches exactly the documents whose value has the identity the filter names, and a filter naming a hash at another length matches no value since the length is part of the identity",
        axis: Lean,
        anchor: "crates/foundation/defra-core/src/blob.rs BlobValue::identity_value, BlobValue::identity_fields, IdentityFields, BlobValue::to_identity_cbor; crates/foundation/pieces/src/value_id.rs ValueId::from_cid",
        model_ref: "BlobIdentity.matches_iff_same_value / another_length_matches_nothing (lake build)",
        tiers: &[Contract],
        bound_by: "tools/integration-test/tests/testo/blob/filter.rs eq_matches_only_the_document_holding_that_identity, in_lists_the_identities_and_nin_the_rest; crates/foundation/defra-core/src/blob.rs a_value_reads_the_map_a_field_stores, a_value_reads_the_identity_map_alone",
    },
];
