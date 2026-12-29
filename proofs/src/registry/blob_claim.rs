use super::{Axis::*, Property, Tier::*};

/// The crates this family's models cover.
pub(super) const CRATES: &str = "db, query";

// The boundary: one document that holds the value and one writer. Which of many
// documents is taken, and how the value is cut again, are not in the model. A
// remote provider cannot join the transaction, so its answer may be as old as
// for every other remote check.
pub(super) const PROPERTIES: &[Property] = &[Property {
    family: "Blob claim",
    name: "OnlyReadable / ClaimedIsStored / Answered — a writer gets a value it did not upload only from a document it may read at the moment its write is stored, the value is still stored then, and the writer always gets an answer",
    axis: Tla,
    anchor: "crates/database/db/src/write/blob_source.rs find, confirm; crates/database/db/src/write/piece_sweep.rs DB::sweep_list; crates/engine/query/src/runner/blob_readable.rs QueryRunner::resolve_blob_readable_input",
    model_ref: "MC_BlobClaim_{Green,Red_NoCheck,Red_StaleAccess,Red_StaleSource}.cfg",
    tiers: &[Boundary],
    bound_by: "crates/database/db/tests/write/blob_source.rs a_write_names_a_value_another_document_holds, a_document_the_reader_is_not_shown_gives_no_value, a_document_purged_before_the_commit_gives_no_value, a_reader_revoked_before_the_commit_gets_no_value; tools/integration-test/tests/testo/blob/claim.rs a_reader_names_the_value_and_nobody_else_does, a_revoked_reader_no_longer_names_the_value",
}];
