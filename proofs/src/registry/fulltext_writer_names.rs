use super::{Axis, Property, Tier};

pub(super) const CRATES: &str = "schema, db, integration-test";
const PLAN: &str = "crates/foundation/schema/src/collection.rs CollectionVersion::validate_index_writer_name, CollectionVersion::validate_no_duplicate_index_names; crates/database/db/src/index/manager/mod.rs IndexManager::from_indexes; crates/database/db/src/merge/merge_handler/definition.rs DbMergeHandler::process_collection_definition_delta_merge";
const CASE: &str = "tools/integration-test/tests/testo/index/dynamic_fulltext.rs a_fulltext_posting_cannot_replace_a_unique_index; crates/database/db/tests/index/manager.rs stored_fulltext_names_cannot_replace_an_ordinary_writer, a_different_fulltext_suffix_keeps_both_writers; crates/database/db/tests/merge/field_definition_overlay.rs a_synced_rename_cannot_shadow_a_local_index; crates/database/db/src/collection/mod.rs duplicate_fulltext_declarations_read_the_sdl_postings_that_writers_maintain";

pub(super) const PROPERTIES: &[Property] = &[
    Property {
        family: "Preserve ordinary writers beside full-text postings",
        name: "Preserve ordinary writers beside full-text postings",
        axis: Axis::Lean,
        anchor: PLAN,
        model_ref: "FulltextWriterNames.no_shadow / independent / postings",
        tiers: &[Tier::Contract],
        bound_by: CASE,
    },
    Property {
        family: "Preserve ordinary writers beside full-text postings",
        name: "INV_Writers",
        axis: Axis::Tla,
        anchor: PLAN,
        model_ref: "MC_FulltextWriterNames_{Green,Red_Create,Red_Restore,Red_Prefix,Red_Posting,Red_DropKey,Red_DropSDL,Red_Bypass}.cfg",
        tiers: &[Tier::Contract],
        bound_by: CASE,
    },
];
