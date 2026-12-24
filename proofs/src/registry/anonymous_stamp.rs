use super::{Axis::*, Property, Tier::*};

/// The crates this family's models cover.
pub(super) const CRATES: &str = "db";

pub(super) const PROPERTIES: &[Property] = &[Property {
    // finalize decided an anonymous caller as the node that signs its
    // stamp, then as everyone; a stamp now always needs an identity.
    family: "Anonymous stamp",
    name: "INV_AnonymousNeverStamps / INV_IdentifiedAsItself — a caller with no identity never stamps, even where a grant to everyone gives finalize; an identified caller only where it finalizes",
    axis: Tla,
    anchor: "crates/database/db/src/access/documents/finalize.rs DB::finalize_document, finalize_attempt",
    model_ref: "MC_AnonymousStamp_{Green,Red_DecideAsSigner,Red_DecideAsEveryone}.cfg",
    tiers: &[Boundary],
    bound_by: "tools/integration-test/tests/testo/acp/dac/documents/anonymous.rs an_anonymous_caller_is_refused_a_stamp_of_the_nodes_document, a_grant_to_everyone_does_not_let_an_anonymous_caller_stamp",
}];
