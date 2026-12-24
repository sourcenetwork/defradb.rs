use super::{Axis::*, Property, Tier::*};

/// The crates this family's models cover.
pub(super) const CRATES: &str = "db, relationship-log";

pub(super) const PROPERTIES: &[Property] = &[Property {
    // A block the node writes under a policy pins at least what each parent
    // pins, or the judge refuses it as pinning less than a parent. Before
    // `pinning_heads` a node writing as its own identity left the attested
    // operations out even on an attested caller's block, and every block
    // left out the refused operations a peer's block pinned: the owner was
    // locked out of its own document.
    family: "Document block pins",
    name: "INV_NoLockout / INV_CleanReplicates / INV_PinCovers — a block the node writes pins every attested operation an attested parent made it keep and every refused operation a parent pins, so no writer is refused for pinning less than a parent; a block with no attested block beneath it pins no attested operation",
    axis: Tla,
    anchor: "crates/database/db/src/access/relationships/store.rs pinning_heads, writing_heads; crates/database/db/src/access/documents/write.rs block_access; crates/database/db/src/access/documents/auto_stamp.rs apply, sign_stamps",
    model_ref: "MC_DocumentPin_{Green,Red_LeaveAttestedOut,Red_DropRefused,Red_PinAllAttested}.cfg",
    tiers: &[Boundary],
    bound_by: "tools/integration-test/tests/testo/acp/dac/documents/mixed_signers.rs the_owner_writes_and_stamps_after_an_attested_writer, the_owner_stamps_an_attested_writers_block; crates/database/db/tests/access/pin_covers.rs an_authority_stamps_beside_a_block_it_attested, the_owner_stamps_a_block_pinning_an_operation_the_node_refused",
}];
