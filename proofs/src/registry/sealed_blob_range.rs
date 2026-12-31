use super::{Axis::*, Property, Tier::*};

/// The crates this family's models cover.
pub(super) const CRATES: &str = "storage, crypto, db";

// AES itself is not modeled: the keystream is any function of a counter and a
// place in its block. That the crate's keystream is the one AES-GCM uses is
// pinned by the tests that seal with one call and open ranges with the other.
pub(super) const PROPERTIES: &[Property] = &[
    Property {
        // A range opens stored bytes by a shift and a keystream position, so a
        // slip in either answers wrong bytes with no error.
        family: "Sealed blob range",
        name: "range_is_the_plain_range / whole_range_is_the_value / past_the_end_is_refused / too_short_is_refused — a range of a sealed value answers exactly the value's own bytes at that place, cut off at the value's end, and never a byte of the nonce or the tag; a range that starts past the end is refused, and so are stored bytes too short to hold a nonce and a tag",
        axis: Lean,
        anchor: "crates/engine/storage/src/stores/sealed_range.rs read_sealed, OVERHEAD; crates/foundation/crypto/src/encryption/aes.rs decrypt_aes_range",
        model_ref: "SealedBlobRange.range_is_the_plain_range / whole_range_is_the_value / past_the_end_is_refused / an_empty_value_answers_nothing / too_short_is_refused / neg_without_the_shift (lake build)",
        tiers: &[Contract],
        bound_by: "crates/engine/storage/src/stores/sealed_range_tests.rs the_whole_value_opens_and_checks_the_tag, ranges_at_the_start_inside_across_and_to_the_last_byte, a_range_past_the_end_is_clamped_to_it, a_range_starting_at_the_end_is_refused; tools/integration-test/tests/testo/blob/encrypted.rs an_encrypted_large_value_reads_back_whole_and_by_range",
    },
    Property {
        // Two blocks under one counter would give away how they differ.
        family: "Sealed blob range",
        name: "sealed_length / never_the_tag_counter / one_counter_one_block — a sealed value is stored 28 bytes longer than it is, its 12-byte nonce and its 16-byte tag, no block of it is hidden under the counter the tag uses, and no two of its blocks share one",
        axis: Lean,
        anchor: "crates/foundation/crypto/src/encryption/aes.rs encrypt_aes, decrypt_aes_range; crates/database/db/src/write/blob_cut.rs seal_and_cut",
        model_ref: "SealedBlobRange.overhead_is_nonce_and_tag / sealed_length / never_the_tag_counter / one_counter_one_block / neg_from_the_tag_counter (lake build)",
        tiers: &[Contract],
        bound_by: "crates/foundation/crypto/src/encryption/aes.rs ranges_of_a_sealed_value_decrypt_to_the_plaintext; tools/integration-test/tests/testo/blob/encrypted.rs a_large_value_in_an_encrypted_field_is_sealed_under_its_own_key",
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
