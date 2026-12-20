use super::{Axis::*, Property, Tier::*};

/// The crates this family's models cover.
pub(super) const CRATES: &str = "db, defra-core, query (#4296)";

pub(super) const PROPERTIES: &[Property] = &[Property {
    family: "Commit status",
    name: "non_composite_shows_none / written_composite_shows_status / delete_shows_deleted / create_shows_active / update_shows_active / deleted_only_from_a_delete / names_distinct — a `_commits` row's `status` is `ACTIVE` for a create's or an update's composite, `DELETED` for a delete's composite and only for it, and null for every field and collection commit, which carry no document status",
    axis: Lean,
    anchor: "crates/database/db/src/read/commits/delta.rs CommitsFetcher::get_status; crates/foundation/defra-core/src/block_signature.rs DocumentStatus::from_u8, DocumentStatus::commit_status_name; crates/database/db/src/block/builder/write.rs write_delete_block_with_inputs",
    model_ref: "CommitStatus.non_composite_shows_none / written_composite_shows_status / delete_shows_deleted / create_shows_active / update_shows_active / deleted_only_from_a_delete / names_distinct",
    tiers: &[Contract],
    bound_by: "tools/integration-test/tests/testo/query/commits/with_status.rs status_marks_the_delete_composite_and_leaves_field_commits_null, version_shows_each_composite_status, branchable_collection_commits_have_no_status",
}];
