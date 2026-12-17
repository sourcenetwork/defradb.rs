use super::{Axis::*, Property, Tier::*};

/// The crates this family's models cover.
pub(super) const CRATES: &str = "defra-core, acp, vera, query, db";

pub(super) const PROPERTIES: &[Property] = &[
    Property {
        family: "Vera object visibility",
        name: "INV_PublicOnlyStated / INV_UnownedReadable / INV_ClosedStatesDenied / INV_LiveMerges / INV_UnsignedRefused / INV_AwaitedWaits / INV_UnownedMerges / INV_UnownedNeverOwned / INV_UpdateNeedsOwnRegistration",
        axis: Tla,
        anchor: "crates/foundation/defra-core/src/block.rs Block::no_owner, Block::states_no_owner; crates/engine/acp/src/unowned.rs UnownedDocuments; crates/engine/acp/src/external.rs ExternalDocumentAcp::stated, ExternalDocumentAcp::document_registration; crates/engine/vera/src/provider.rs ObjectRegistration, VeraProvider::query_object_registration; crates/engine/vera/src/dac.rs VeraDocumentACP::document_registration; crates/engine/acp/src/dac.rs DocumentRegistration; crates/engine/acp/src/read_access.rs DirectChecker::object_access; crates/engine/query/src/txn/context.rs document_registration_with_projection, document_registration_with_prepared_inputs; crates/database/db/src/merge/unsigned.rs refuses_unsigned; crates/database/db/src/merge/merge_handler/composite.rs prepare_composite_merge; crates/database/db/src/merge/acp_merge_handler.rs governed_by, governor, on_protected_update, on_protected_composite, on_encrypted_link",
        model_ref: "MC_VeraObjectVisibility_{Green,Red_*}.cfg",
        tiers: &[Boundary],
        bound_by: "crates/engine/vera/src/dac/tests.rs vera_alone_reads_an_absent_object_as_awaited, the_owed_gate_opens_only_an_absent_object_that_states_no_owner; crates/engine/acp/src/external/unowned_tests.rs an_absent_document_without_the_record_waits, a_document_with_the_record_is_never_given_an_owner; crates/database/db/tests/merge/registration_lag.rs a_named_creators_document_waits_for_its_registration_and_is_then_governed, a_document_that_states_no_owner_is_public_on_a_receiver_with_its_updates, a_document_that_states_no_owner_is_never_given_one, an_unsigned_document_of_a_policy_collection_is_refused; crates/database/db/tests/merge/acp_merge_handler.rs a_live_collection_decides_for_a_document_with_no_owner_and_for_its_updates, a_live_collection_does_not_stand_in_for_a_document_awaiting_its_registration",
    },
    Property {
        family: "Vera object visibility",
        name: "archived_read_denied / archived_merge_denied / retired_read_denied / retired_merge_denied / live_merge_admitted / absent_read_matches_statement / unsigned_is_refused / awaited_waits / unowned_merges / unowned_never_owned / update_needs_own_registration / collection_update_needs_collection_grant / live_update_needs_signed_grant",
        axis: Lean,
        anchor: "crates/foundation/defra-core/src/block.rs Block::no_owner; crates/engine/acp/src/unowned.rs UnownedDocuments; crates/engine/acp/src/external.rs ExternalDocumentAcp::stated; crates/engine/vera/src/provider.rs ObjectRegistration; crates/engine/vera/src/dac.rs VeraDocumentACP::document_registration; crates/engine/acp/src/dac.rs DocumentRegistration; crates/database/db/src/merge/unsigned.rs refuses_unsigned; crates/database/db/src/merge/acp_merge_handler.rs governed_by, on_protected_update",
        model_ref: "VeraObjectVisibility (lake build)",
        tiers: &[Boundary],
        bound_by: "crates/engine/vera/src/dac/tests.rs vera_alone_reads_an_absent_object_as_awaited; crates/database/db/tests/merge/acp_merge_handler.rs a_live_collection_decides_for_a_document_with_no_owner_and_for_its_updates",
    },
    Property {
        family: "Vera object visibility",
        name: "round_trip / encode_injective / unstated_keeps_its_bytes / statement_is_signed / own_signature_verifies / altered_statement_fails, with the RED red_unsigned_statement_goes_unnoticed: the statement that a document has no owner has one encoding and is covered by the block's signature",
        axis: Lean,
        anchor: "crates/foundation/defra-core/src/block.rs Block::no_owner, deserialize_no_owner; crates/foundation/defra-core/src/block_encode.rs write_block; crates/database/db/src/block/verify.rs verify_signature_bytes; crates/database/db/src/merge/merge_handler/composite_persist.rs persist_merged_document",
        model_ref: "BlockNoOwner (lake build)",
        tiers: &[Boundary],
        bound_by: "crates/foundation/defra-core/tests/integration/block_no_owner.rs the_statement_is_the_key_no_owner_set_to_true_between_links_and_signature, a_block_without_the_statement_keeps_its_bytes, a_false_statement_on_the_wire_is_refused; crates/database/db/tests/merge/registration_lag.rs a_genesis_whose_statement_was_altered_fails_its_signature",
    },
];
