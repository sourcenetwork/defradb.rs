use super::{Axis::*, Property, Tier::*};

/// The crates this family's models cover.
pub(super) const CRATES: &str = "storage, crypto, db";

// AES itself is not modeled: a cipher is any pair of functions that adds 28 bytes
// to a block and undoes itself. That the crate's cipher seals the block's number
// in is pinned by the test that moves a stored block.
pub(super) const PROPERTIES: &[Property] = &[
    Property {
        // A range works out which blocks to open and which bytes to cut off, so a
        // slip in either answers wrong bytes with no error.
        family: "Sealed blob range",
        name: "range_is_the_plain_range / past_the_end_is_refused / too_short_is_refused / an_empty_value_answers_nothing / neg_without_the_number — a range of a sealed value answers exactly the value's own bytes at that place, cut off at the value's end, and never a byte of a nonce or a tag; a range that starts past the end is refused, an empty value asked for bytes among them, and so are stored bytes too short for one block; without the number sealed in, a moved block would be read as if it were in place",
        axis: Lean,
        anchor: "crates/engine/storage/src/stores/sealed_range.rs read_sealed, plain_len",
        model_ref: "SealedBlobRange.range_is_the_plain_range / past_the_end_is_refused / too_short_is_refused / an_empty_value_answers_nothing / neg_without_the_number (lake build)",
        tiers: &[Contract],
        bound_by: "crates/engine/storage/src/stores/sealed_range_tests.rs ranges_across_blocks_read_back, a_moved_block_does_not_open, a_changed_byte_fails_a_range, a_range_past_the_end_is_clamped_to_it, a_range_starting_at_the_end_is_refused; tools/integration-test/tests/testo/blob/encrypted.rs an_encrypted_large_value_reads_back_whole_and_by_range",
    },
    Property {
        // The plain length is worked out from the stored one, and a block sealed
        // again under the same nonce keeps its stored bytes.
        family: "Sealed blob range",
        name: "full_block_is_64_kib / stored_length / size_from_stored / block_is_where_it_is_looked_for / a_changed_block_leaves_the_others — a sealed value is stored 28 bytes longer for every block, that length alone gives the plain length back, block i starts at i times 64 KiB, and under fixed nonces other bytes in one block leave the stored bytes of the others as they were",
        axis: Lean,
        anchor: "crates/engine/storage/src/stores/sealed_range.rs seal_blocks, sealed_len, plain_len; crates/database/db/src/write/blob_cut.rs seal_and_cut; crates/foundation/crypto/src/encryption/aes.rs encrypt_aes_in_place",
        model_ref: "SealedBlobRange.full_block_is_64_kib / stored_length / size_from_stored / block_is_where_it_is_looked_for / a_changed_block_leaves_the_others (lake build)",
        tiers: &[Contract],
        bound_by: "crates/engine/storage/src/stores/sealed_range_tests.rs lengths_around_a_block_border, plain_len_refuses_lengths_no_value_has, the_whole_value_opens_and_checks_the_tag; tools/integration-test/tests/testo/blob/encrypted.rs a_large_value_in_an_encrypted_field_is_sealed_under_its_own_key",
    },
    Property {
        // An edit encrypts its value while the bytes still arrive, so where one part
        // ends must not show in what is stored.
        family: "Sealed blob range",
        name: "parts_are_stored_as_the_whole — a value that arrives in parts, split anywhere, is stored as the same blocks under the same numbers as one sealed whole, its last block only when it is not full or the value is empty",
        axis: Lean,
        anchor: "crates/engine/storage/src/stores/sealed_range.rs BlockSealer; crates/database/db/src/write/blob_writer.rs write, end",
        model_ref: "SealedBlobRange.parts_are_stored_as_the_whole (lake build)",
        tiers: &[Contract],
        bound_by: "crates/engine/storage/src/stores/sealed_range_tests.rs a_value_sealed_in_parts_opens_as_the_whole; crates/entry-points/defra-node/tests/integration/blob_edit.rs an_edit_of_an_encrypted_value_stores_no_plain_bytes",
    },
    Property {
        // Two seals of the same bytes differ, and an immutable field is compared
        // by what is stored, here and on every peer.
        family: "Sealed blob range",
        name: "same_bytes_are_accepted / other_bytes_are_refused / key_is_the_inputs / the_answer_stays_the_answer / passed_on_is_the_inputs — the same bytes written again to an immutable field keep their stored form, sealed or clear, and are accepted, other bytes are refused, and a sealed value a lens answers stays that value and gets a key only from the lens's own input document",
        axis: Lean,
        anchor: "crates/database/db/src/write/blob_cut.rs keep_immutable_seals; crates/database/db/src/collection/validation.rs validate_immutable_fields; crates/database/db/src/merge/merge_handler/composite_fields.rs check_immutable_delta; crates/database/db/src/definition/migration/helpers.rs with_seal_key",
        model_ref: "SealedBlobKeep.same_bytes_are_accepted / other_bytes_are_refused / key_is_the_inputs / the_answer_stays_the_answer / passed_on_is_the_inputs / neg_any_value_of_the_input / neg_a_new_seal_is_refused / neg_a_seal_on_a_clear_value_is_refused (lake build)",
        tiers: &[Contract],
        bound_by: "crates/database/db/tests/write/blob_sealed.rs an_immutable_value_written_again_with_encryption_keeps_its_seal, a_clear_immutable_value_written_again_with_encryption_stays_clear; crates/database/db/tests/definition/helpers.rs a_sealed_blob_keeps_its_key_through_a_lens_and_gets_no_other_documents_key",
    },
];
