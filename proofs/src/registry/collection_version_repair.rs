use super::{Axis::*, Property, Tier::*};

pub(super) const CRATES: &str = "db";

pub(super) const PROPERTIES: &[Property] = &[
    Property {
        family: "Collection version repair",
        name: "INV_RefusedUntouched / INV_KnownOrphanOnly / INV_NoStalePlaceholderIndex",
        axis: Tla,
        anchor: "crates/database/db/src/database/mod.rs DB::finish_open; crates/database/db/src/definition/loader.rs repair_orphaned_collection_version_indexes; crates/database/db/src/collection/ops/create.rs DB::create_collection_with_txn; crates/database/db/src/merge/merge_handler/definition.rs DbMergeHandler::process_collection_definition_delta_merge",
        model_ref: "MC_CollectionVersionRepair_{Green,Red_Early,Red_Stale,Red_Unreadable,Red_Placeholder}.cfg",
        tiers: &[Boundary],
        bound_by: "crates/database/db/tests/definition/loader_repair.rs newer_format_is_refused_without_repairing_version_indexes, startup_repair_keeps_live_and_unreadable_entries_and_reload_is_read_only, local_create_removes_the_replaced_placeholder_index; crates/database/db/tests/merge/collection_predecessor.rs a_patch_waits_for_the_full_predecessor_instead_of_rebuilding_it",
    },
    Property {
        family: "Collection version repair",
        name: "CollectionVersionRepair.missing_removed / unreadable_kept / matching_kept / mismatch_removed / placeholder_removed / matching_index_kept",
        axis: Lean,
        anchor: "crates/database/db/src/definition/loader.rs repair_orphaned_collection_version_indexes; crates/database/db/src/collection/ops/create.rs DB::create_collection_with_txn",
        model_ref: "CollectionVersionRepair (lake build)",
        tiers: &[Boundary],
        bound_by: "crates/database/db/tests/definition/loader_repair.rs startup_repair_keeps_live_and_unreadable_entries_and_reload_is_read_only, local_create_removes_the_replaced_placeholder_index",
    },
];
