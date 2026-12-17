use super::{Axis::*, Property, Tier::*};

pub(super) const CRATES: &str = "db";

pub(super) const PROPERTIES: &[Property] = &[
    Property {
        family: "Reserved block priority",
        name: "INV_Check / INV_Increment",
        axis: Tla,
        anchor: "crates/database/db/src/block/builder/mod.rs next_block_priority; crates/database/db/src/merge/merge_handler/composite.rs process_composite_fast, prepare_composite_merge, process_composite_delta_in_txn; crates/database/db/src/merge/merge_handler/collection.rs process_collection_delta_once, process_collection_delta_body, process_collection_delta_in_txn, process_collection_delta_in_txn_body, judge_linked_priorities_in; crates/database/db/src/merge/merge_handler/composite_fields.rs process_linked_field_blocks; crates/database/db/src/chunk/replace_late.rs read_late_chunk_fields; crates/database/db/src/merge/merge_handler/field.rs merge_field_delta_in_txn; crates/database/db/src/merge/merge_handler/history_walk.rs history_page; crates/database/db/src/merge/merge_handler/error.rs MergeError::UnadvanceablePriority",
        model_ref: "MC_BlockPriority_{Green,Red_AcceptReserved,Red_EmitReserved}.cfg",
        tiers: &[Contract],
        bound_by: "crates/database/db/src/block/builder/mod.rs the_reserved_priority_and_its_predecessor_have_no_successor; crates/database/db/src/merge/merge_handler/error.rs a_reserved_priority_is_terminal_and_fails_the_block; crates/database/db/tests/merge/collection_history_control.rs a_reserved_link_priority_is_judged_before_any_sibling_merges, an_unreadable_link_does_not_mask_a_reserved_sibling, a_reserved_field_priority_is_judged_before_any_sibling_merges, a_reserved_field_fails_before_a_missing_link_and_on_standalone_delivery, a_reserved_collection_root_and_a_reserved_composite_ancestor_are_not_applied, a_reserved_composite_root_is_refused_before_identity_deferral, a_paged_reserved_ancestor_precedes_its_missing_parent; crates/database/db/tests/merge/collection_block_links.rs a_reserved_composite_ancestor_in_a_parent_collection_refuses_the_root; crates/database/db/tests/merge/chunk_embedding_switch.rs late_replacement_rejects_reserved_fields_and_commits_the_valid_chunk_with_its_retry_marker; crates/database/db/tests/block/builder_write_priority_tests.rs legacy_exhausted_head_refuses_an_update_and_keeps_its_heads",
    },
    Property {
        family: "Reserved block priority",
        name: "INV_NoIncompleteDocument / INV_KeepCompleteSibling / INV_NoEarlyAncestorRecord / INV_RootRemainsHead / INV_RetryCompletesAncestor / LIVE_FinishReadyRetry",
        axis: Tla,
        anchor: "crates/database/db/src/merge/merge_handler/collection.rs judge_linked_priorities_in, process_collection_delta_body, process_collection_delta_in_txn, process_collection_delta_in_txn_body, append_merged_collection_head",
        model_ref: "MC_CollectionPartialAncestor_{Green,Red_ApplyMissing,Red_DropSibling,Red_MarkIncomplete,Red_StopAtAncestor,Red_DropRetry,Red_PromoteAncestor}.cfg",
        tiers: &[Contract],
        bound_by: "crates/database/db/tests/merge/collection_block_links.rs the_batch_walk_leaves_an_incomplete_ancestor_mergeable",
    },
    Property {
        family: "Reserved block priority",
        name: "BlockPriority.check_iff / increment_iff / increment_preserves_check / predecessor_is_admitted_without_successor",
        axis: Lean,
        anchor: "crates/database/db/src/block/builder/mod.rs next_block_priority; crates/database/db/src/merge/merge_handler/composite.rs prepare_composite_merge; crates/database/db/src/merge/merge_handler/error.rs MergeError::UnadvanceablePriority",
        model_ref: "BlockPriority.lean",
        tiers: &[Contract],
        bound_by: "crates/database/db/src/block/builder/mod.rs the_reserved_priority_and_its_predecessor_have_no_successor; crates/database/db/src/merge/merge_handler/error.rs a_reserved_priority_is_terminal_and_fails_the_block",
    },
];
