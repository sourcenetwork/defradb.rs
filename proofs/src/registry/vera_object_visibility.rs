use super::{Axis::*, Property, Tier::*};

/// The crates this family's models cover.
pub(super) const CRATES: &str = "defra-core, acp, vera, query, db";

pub(super) const PROPERTIES: &[Property] = &[
    Property {
        family: "Vera object visibility",
        name: "round_trip / encode_injective / unstated_keeps_its_bytes / statement_is_signed / own_signature_verifies / altered_statement_fails, with the RED red_unsigned_statement_goes_unnoticed: the statement that a document has no owner has one encoding and is covered by the block's signature",
        axis: Lean,
        anchor: "crates/foundation/defra-core/src/block.rs Block::no_owner, deserialize_no_owner; crates/foundation/defra-core/src/block_encode.rs write_block; crates/database/db/src/block/verify.rs verify_signature_bytes; crates/database/db/src/merge/merge_handler/composite_persist.rs persist_merged_document",
        model_ref: "BlockNoOwner (lake build)",
        tiers: &[Boundary],
        bound_by: "crates/foundation/defra-core/tests/block_no_owner.rs the_statement_is_the_key_no_owner_set_to_true_between_links_and_signature, a_block_without_the_statement_keeps_its_bytes, a_false_statement_on_the_wire_is_refused; crates/database/db/tests/merge/registration_lag.rs a_genesis_whose_statement_was_altered_fails_its_signature",
    },
];
