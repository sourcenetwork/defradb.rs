use super::{Axis::*, Property, Tier::*};

/// The crates this family's models cover.
pub(super) const CRATES: &str = "schema, db";

// What a cut does is not modeled here: the sizes a `Blob` field is cut at are
// what these rules guard, and the cut itself is pinned by
// `crates/foundation/pieces/tests/crosscheck.rs` and
// `crates/foundation/pieces/tests/golden.rs`. The wire shape
// of a `@pieces` directive in SDL and the way the settings ride in a field's id
// are pinned by `crates/foundation/schema/tests/pieces_tests.rs`, not by the
// model.
pub(super) const PROPERTIES: &[Property] = &[
    Property {
        // Both a schema author and a peer's definition block hand the node
        // these numbers, so the check is the whole guard: the model states it as
        // one yes-or-no answer whose yes is exactly the cutter and its version
        // plus the four bounds, and the crate's own tests pin the answer to the
        // refusal a caller sees.
        family: "Blob piece rules",
        name: "accepted_iff / errors_nil_iff / refused_iff_error — the check accepts exactly the settings that name the cutter this build runs at the version it reads, whose minimum meets the four KiB floor, whose maximum stays under the four MiB ceiling and whose three sizes come in order, and it refuses exactly the settings it reports an error for, so no version is stored whose blobs cannot be cut",
        axis: Lean,
        anchor: "crates/foundation/schema/src/pieces_rules.rs piece_settings_errors, ensure_piece_settings, MIN_PIECE_KIB, MAX_PIECE_KIB, PieceSettingsError; crates/foundation/schema/src/pieces.rs PieceSettings, DEFAULT_PIECE_CUTTER, DEFAULT_PIECE_CUTTER_VERSION",
        model_ref: "BlobPieceRules.accepted_iff / unknown_cutter_refused / unknown_version_refused / errors_nil_iff / refused_iff_error (lake build)",
        tiers: &[Boundary],
        bound_by: "crates/foundation/schema/tests/pieces_tests.rs a_min_below_the_range_is_refused, a_max_above_the_range_is_refused, sizes_out_of_order_are_refused, an_avg_above_max_is_refused, the_edges_of_the_range_pass, a_cutter_this_build_cannot_run_is_refused",
    },
    Property {
        // The defaults are the one setting a schema author did not write, so
        // they are the one most likely to drift out of its own rules.
        family: "Blob piece rules",
        name: "defaults_pass / the_edges_pass / accepted_bytes_ordered — the settings a bare `Blob` is given pass the rules without a check, the floor and the ceiling are themselves accepted, and accepted settings stay in order once read as the bytes the cutter reads",
        axis: Lean,
        anchor: "crates/foundation/schema/src/pieces.rs PieceSettings::fastcdc, PieceSettings::with_sizes_kib, min_bytes, avg_bytes, max_bytes, DEFAULT_PIECE_MIN_KIB, DEFAULT_PIECE_AVG_KIB, DEFAULT_PIECE_MAX_KIB; crates/foundation/schema/src/pieces_rules.rs piece_settings_errors",
        model_ref: "BlobPieceRules.defaults_pass / the_edges_pass / accepted_bytes_ordered (lake build)",
        tiers: &[Boundary],
        bound_by: "crates/foundation/schema/tests/pieces_tests.rs the_defaults_follow_the_rules, the_edges_of_the_range_pass, the_settings_are_kept_in_kib_and_read_in_bytes, a_bare_blob_takes_the_defaults_in_kib",
    },
    Property {
        // The first version decides which fields may carry the settings at all,
        // and the node checks it on both paths — an authored schema and a peer's
        // block — so the rule is stated once here.
        family: "Blob piece rules",
        name: "first_accepted_iff / a_default_blob_is_a_valid_first_field / a_blob_without_settings_refused / settings_off_a_blob_refused — a first version's field is accepted exactly when it is a `Blob` that carries the settings, which rejects both a `Blob` naming none and settings on a field that is not one",
        axis: Lean,
        anchor: "crates/foundation/schema/src/pieces_rules.rs collection_piece_settings_errors, is_blob_field, PieceSettingsError; crates/foundation/schema/src/pieces.rs PieceSettings::fastcdc",
        model_ref: "BlobPieceRules.first_accepted_iff / a_default_blob_is_a_valid_first_field (lake build)",
        tiers: &[Boundary],
        bound_by: "crates/foundation/schema/tests/pieces_tests.rs a_blob_with_the_defaults_is_a_valid_new_collection, a_blob_without_settings_is_refused, settings_on_a_field_that_is_not_a_blob_are_refused, a_field_that_is_not_a_blob_lists_no_pieces",
    },
    Property {
        // The pieces already stored were cut with the settings the version they
        // were written under stated, so a later version that re-cuts them under
        // other sizes would be read as pieces it does not hold.
        family: "Blob piece rules",
        name: "changed_settings_refused / gaining_settings_refused / kept_self / chain_keeps_settings / chain_end_keeps_start / chain_two_iff / neg_two_versions_differ — a later version that changes a field's settings, or gives them to a field that had none, is refused, while re-stating them is allowed, so the settings of a field a chain of versions keeps are the settings the first version stated; without the rule two versions of one field share nothing",
        axis: Lean,
        anchor: "crates/foundation/schema/src/pieces_rules.rs ensure_piece_settings_kept, PieceSettingsError; crates/foundation/schema/src/pieces.rs PieceSettings",
        model_ref: "BlobPieceRules.changed_settings_refused / gaining_settings_refused / chain_keeps_settings / neg_two_versions_differ (lake build)",
        tiers: &[Boundary],
        bound_by: "crates/foundation/schema/tests/pieces_tests.rs a_patch_may_not_change_the_sizes, a_patch_may_not_add_the_settings, a_patch_that_keeps_the_settings_passes, the_settings_are_part_of_the_field_id",
    },
    Property {
        // A patch that renames a field keeps its ID, so the check has to find the
        // field by that ID: the name cannot be the key, or a rename and a size
        // change together slip past and the pieces already cut are read at other
        // sizes. Both lookups follow one rule: two fields are the same when
        // both carry the same non-empty ID, and by name only when neither
        // carries an ID, so a stored field with an ID is never matched by name
        // and an ID-less or fresh-ID next field under its name is new.
        family: "Blob piece rules",
        name: "a_rename_cannot_carry_a_change / a_rename_that_keeps_the_settings_passes / keyed_kept_self / keyed_chain_keeps_settings / keyed_chain_end_keeps_start / keyed_chain_two_iff / name_matching_lets_a_rename_carry_a_change / a_new_field_under_a_stored_name_is_not_compared / an_id_less_field_replaced_by_a_new_id_field_is_not_compared / an_id_less_field_keeps_its_sizes / an_id_less_field_renamed_is_dropped_and_added / statesFor_id_field_is_not_matched_to_an_id_less_field_under_the_name — a field the next version states under the previous version's ID keeps its settings whatever it is now called, a rename that keeps the sizes passes, matching by name instead lets a rename carry a size change, a field with a fresh ID — or an ID-less next field under an ID-bearing stored field's name, or a stored field with no ID replaced by one with an ID — is new and states its own sizes, an ID-less field under a new name is dropped and added, and a stored field with an ID is never matched by name",
        axis: Lean,
        anchor: "crates/foundation/schema/src/pieces_rules.rs ensure_piece_settings_kept; crates/foundation/schema/src/collection.rs CollectionVersion::field_by_id, CollectionVersion::field_by_name",
        model_ref: "BlobPieceRules.a_rename_cannot_carry_a_change / keyed_chain_keeps_settings / name_matching_lets_a_rename_carry_a_change / a_new_field_under_a_stored_name_is_not_compared / an_id_less_field_replaced_by_a_new_id_field_is_not_compared / an_id_less_field_keeps_its_sizes / an_id_less_field_renamed_is_dropped_and_added / statesFor_id_field_is_not_matched_to_an_id_less_field_under_the_name (lake build)",
        tiers: &[Boundary],
        bound_by: "crates/foundation/schema/tests/pieces_tests.rs the_sizes_are_matched_by_identity_not_name, a_rename_cannot_carry_a_size_change_through_a_patch, a_new_blob_replacing_an_id_less_field_may_have_its_own_sizes, a_new_id_less_blob_under_a_stored_blobs_name_may_have_its_own_sizes; crates/database/db/tests/collection/blob_pieces.rs a_rename_cannot_carry_a_size_change, a_patch_may_replace_a_self_reference_with_a_blob_of_the_same_name, a_patch_may_drop_a_blob_and_add_a_new_one_with_the_same_name",
    },
    Property {
        // A definition block arrives from a peer in any order and with whatever
        // the peer wrote, and a local patch is read the same way, so the rules
        // run on both. A first version's fields follow the size rules, a patch's
        // fields follow them too — including a field the patch adds, which the
        // previous version cannot vouch for, and a field whose kind the patch
        // changes, which gains or loses the rules — and a patch keeps the
        // settings of the fields it keeps, found by their identity, so a rename
        // carries no size change. Nothing beyond those rules is refused: a
        // `Blob` an older node stored without settings does not hold up a patch
        // to another field.
        family: "Blob piece rules",
        name: "TypeOK / StoredValid / MergedKeepsSettings / RefusedOnlyWhenBroken: a stored version's `Blob` fields state sizes a schema could declare, every version the node takes keeps the settings of the fields it keeps, whether it is the first version or a patch, and the node refuses only versions that break those rules, so a stored `Blob` without settings does not hold up a patch to another field",
        axis: Tla,
        anchor: "crates/database/db/src/merge/merge_handler/definition.rs process_collection_definition_delta_merge; crates/database/db/src/merge/merge_handler/definition_pieces.rs piece_settings_error, reject_piece_settings; crates/foundation/schema/src/pieces_rules.rs piece_settings_errors, collection_piece_settings_errors, piece_fields_to_check, ensure_piece_settings_kept; crates/foundation/schema/src/definition_validation/pieces_validators.rs validate_pieces, validate_pieces_not_modified",
        model_ref: "MC_PieceSettingsSync_{Green}.cfg (GREEN) / MC_PieceSettingsSync_{Red_NoFirstRules,Red_NoPatchRules,Red_NoMergeGuard,Red_NoIdentityCheck,Red_NoKindCheck}.cfg (RED)",
        tiers: &[Contract],
        bound_by: "crates/database/db/tests/merge/blob_pieces.rs a_first_definition_on_a_cutter_this_build_cannot_run_is_refused, a_synced_patch_that_changes_the_pieces_is_refused, a_synced_patch_that_keeps_the_pieces_is_merged, a_synced_patch_adding_a_blob_without_pieces_is_refused, a_synced_patch_adding_a_blob_with_bad_sizes_is_refused, a_synced_patch_changing_a_string_to_blob_without_pieces_is_refused, a_synced_patch_changing_a_blob_to_string_keeps_no_pieces; crates/foundation/schema/tests/pieces_tests.rs the_sizes_are_matched_by_identity_not_name, a_patch_may_not_add_a_blob_without_settings, a_patch_may_not_add_a_blob_with_bad_sizes, a_rename_cannot_carry_a_size_change_through_a_patch, a_patch_may_not_change_a_string_field_to_a_blob_without_settings, a_patch_may_not_change_a_blob_with_settings_to_a_string, a_blob_stored_without_settings_does_not_block_a_patch_to_another_field, a_replacement_blob_sharing_a_stored_blobs_name_is_new_and_needs_settings, a_new_field_with_no_id_under_a_stored_blobs_name_needs_settings, a_new_blob_replacing_an_id_less_field_may_have_its_own_sizes; crates/database/db/tests/collection/blob_pieces.rs a_patch_cannot_add_a_blob_without_pieces, a_patch_cannot_add_a_blob_with_bad_sizes, a_rename_cannot_carry_a_size_change, a_patch_may_replace_a_self_reference_with_a_blob_of_the_same_name",
    },
];
