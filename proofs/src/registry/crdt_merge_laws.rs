use super::{Axis::*, Property, Tier::*};

/// The crates this family's models cover.
pub(super) const CRATES: &str = "crdt, defra-core, db";

pub(super) const PROPERTIES: &[Property] = &[
    Property {
        family: "CRDT merge laws",
        name: "Equal-priority local and replicated writes converge; a legacy document cannot overturn the register",
        axis: Tla,
        anchor: "crates/building-blocks/crdt/src/field/lww.rs LwwField::block_state; crates/database/db/src/merge/merge_handler/field_state.rs DbMergeHandler::merge_field_state; crates/database/db/src/collection/value.rs Collection::merge_resolved_document_value; crates/database/db/src/collection/index.rs Collection::create_prepared_with_indexes, Collection::update_with_indexes_parts; crates/database/db/src/merge/merge_handler/composite_persist.rs DbMergeHandler::persist_merged_document",
        model_ref: "MC_LwwBlockProjection_{Green,Red_RawBlock,Red_LegacyPart,Red_LegacyRegister,Red_RawKey,Red_AppliedOnly,Red_AnyChange}.cfg",
        tiers: &[Contract],
        bound_by: "tools/integration-test/tests/testo/net/simple/peer/crdt/lww_convergence.rs concurrent_datetime_updates_converge_after_reconnect; tools/integration-test/tests/testo/mutation/update/field_kinds/register_values.rs blob_array_ties_match_local_bytes; crates/database/db/tests/merge/merge_handler_tests.rs legacy_blob_part_agrees_with_register, a_legacy_integer_seed_is_projected_before_the_float_tie_break, a_losing_branch_journals_only_a_visible_legacy_repair",
    },
    Property {
        family: "CRDT merge laws",
        name: "Projecting both representations to the declared value preserves the LWW winner on either writer",
        axis: Lean,
        anchor: "crates/building-blocks/crdt/src/field/lww.rs LwwField::state, LwwField::block_state, LwwField::merge",
        model_ref: "DefraConvergence.PriorityReconcile.projected_writers_converge, projected_key_removed, losing_repair_visible, typed_result_repeats, exact_integer_votes, negative_json_exact, negative_json_overflow (lake build)",
        tiers: &[Contract],
        bound_by: "crates/building-blocks/crdt/tests/integration/field_contract.rs lww_block_state_of_a_write_equals_its_local_state, lww_equal_priority_writes_converge_on_the_canonical_state; tools/integration-test/tests/testo/mutation/update/field_kinds/register_values.rs unique_float_index_uses_the_stored_value; crates/database/db/tests/merge/merge_handler_tests.rs a_losing_branch_journals_only_a_visible_legacy_repair",
    },
    Property {
        family: "CRDT merge laws",
        name: "Document comparisons and stale register repair keep exact JSON integers, zero signs and DateTime offsets",
        axis: Tla,
        anchor: "crates/building-blocks/document/src/encoding_cbor.rs register_json_to_cbor; crates/building-blocks/document/src/encoding.rs register_number, same_register_json, same_register_json_array, float64_to_json; crates/database/db/src/collection/validation.rs Collection::validate_immutable_fields; crates/database/db/src/collection/value.rs same_register; crates/database/db/src/collection/unchanged.rs Collection::retain_changed_fields; crates/database/db/src/write/autocommit/update.rs run_update_attempt; crates/database/db/src/merge/merge_handler/field_state.rs DbMergeHandler::reseed_from_document",
        model_ref: "MC_LwwDocumentVotes_{Green,Red_Immutable,Red_Seed,Red_Offset,Red_Raw,Red_Sign,Red_Spelling,Red_Unsigned,Red_Input,Red_Overflow}.cfg",
        tiers: &[Contract],
        bound_by: "tools/integration-test/tests/testo/mutation/update/field_kinds/register_values.rs immutable_datetime_compares_stored_text_with_the_wire_timestamp, json_block_rejects_integers_below_the_signed_minimum, immutable_json_distinguishes_adjacent_integers, datetime_arrays_keep_replacement_offsets, repeating_integral_json_keeps_original_commits, immutable_registers_reject_zero_sign_changes, mutable_registers_store_zero_sign_changes; tools/integration-test/tests/testo/mutation/update/field_kinds/register_native.rs adjacent_unsigned_json_votes_conflict, float32_votes_follow_the_stored_precision, float64_votes_follow_the_stored_precision, float_array_updates_return_the_stored_values, integral_json_satisfies_the_precondition, opposite_zero_sign_is_stale, whole_document_save_retains_new_offsets; crates/database/db/tests/write/unchanged_fields.rs json_repeats_and_conditional_updates_use_register_numbers, signed_zero_changes_scalar_array_and_json_votes; crates/database/db/tests/collection/part_ids.rs whole_document_put_preserves_only_untouched_legacy_registers; crates/database/db/tests/merge/merge_handler_tests.rs json_document_seeds_keep_exact_integers, a_replicated_immutable_float32_accepts_the_same_rounded_integer, a_replicated_immutable_float64_accepts_the_same_integer, a_replicated_immutable_datetime_accepts_the_same_timestamp",
    },
    Property {
        family: "CRDT merge laws",
        // Generic CrdtField core (DefraConvergence.CrdtField): comm+assoc => the merge
        // fold is order-independent (every field). Idempotence is the dividing line:
        // LWW (lwwMerge) is idempotent => a join-semilattice, re-delivery-safe, no dedup
        // (lww_dup_safe); the counter (Int +, including PNCounter negative deltas)
        // is NOT idempotent (counter_not_idempotent) => it must apply each delta
        // exactly once, the algebraic root of the #4935 double-apply. Counter, LWW,
        // and the mixed Counter×LWW product fully instantiate the core (counterCM /
        // lwwCM / mixedCM). PNCounter is the same signed-delta algebra with
        // decrement enabled, covered by singleStore_pncounter_converges and exact
        // live/restart/storm behavioral tests. The mixed product's cross-field
        // materialization hazard is checked by MixedFieldMaterialization.
        name: "CrdtField: comm+assoc => order-independent; PNCounter refines to signed Counter; mixed Counter×LWW inherits dedup",
        axis: Lean,
        anchor: "crates/building-blocks/crdt/src/field/lww.rs LwwField::merge; crates/building-blocks/crdt/src/field/counter.rs CounterField::merge; crates/building-blocks/crdt/src/stored.rs StoredDocument::apply componentwise field merge",
        model_ref: "DefraConvergence.MixedField (lake build); MC_MixedFieldMaterialization_Green.cfg",
        tiers: &[Contract, Pending(3411)],
        bound_by: "proofs/tests/lean_conformance.rs lean_merge_result_vocab_matches_rust",
    },
    Property {
        family: "CRDT merge laws",
        name: "PCounterGuard: the positive counter's op accepts only non-negative values, so its value never decreases under any run of accepted or refused writes whose sum stays inside i64 (an i64 sum wraps, as in Go)",
        axis: Lean,
        anchor: "crates/building-blocks/crdt/src/field/counter.rs CounterField::op; crates/building-blocks/crdt/tests/integration/field_contract.rs only_the_positive_counter_refuses_a_negative_value",
        model_ref: "DefraConvergence.PCounterGuard.run_ge (lake build)",
        tiers: &[Contract],
        bound_by: "crates/building-blocks/crdt/tests/integration/field_contract.rs only_the_positive_counter_refuses_a_negative_value",
    },
];
