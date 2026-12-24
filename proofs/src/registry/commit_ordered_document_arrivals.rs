use super::{Axis::*, Property, Tier::*};

/// The crates this family's models cover.
pub(super) const CRATES: &str = "db, storage (pinned regolith)";

pub(super) const PROPERTIES: &[Property] = &[
    Property {
        family: "Commit-ordered document arrivals",
        name: "dense positions / commit order / at-most-once / snapshot prefix",
        axis: Tla,
        anchor: "crates/database/db/src/event/arrivals.rs record; crates/engine/storage/src/backends/regolith/transaction.rs append; crates/database/db/tests/read/arrival_transactions.rs",
        model_ref: "regolith@055589006356738a31ee3b0e965d8e2a9c5bc057 proofs/tla/CommitOrderedAppend.tla (GREEN Groups/Pipeline/Faults, RED Counter/OnceFromView/AssignBeforeValidation) / MC_Arrivals_{Green,Red_Counter,Red_Detached,Red_DetachedOrder,Red_StampLatest}.cfg",
        tiers: &[Behavioral],
        bound_by: "crates/database/db/tests/read/arrival_transactions.rs reversed_concurrent_commits_receive_cursors_in_commit_order, rollback_is_atomic_and_duplicate_arrivals_do_not_advance, cursor_survives_database_reopen",
    },
    Property {
        family: "Commit-ordered document arrivals",
        name: "INV_Head / INV_Kept / INV_Reclaimed / INV_ByDoc / INV_Page — a full truncate retires the captured prefix immediately, preserving numbering and later rows through overlapping cleanup. A repeated DocID gets one fresh ticket visible with or without a filter, including on historical stores",
        axis: Tla,
        anchor: "crates/database/db/src/collection/ops/truncate/all.rs truncate_documents/collect_doc_short_ids; crates/database/db/src/event/arrivals.rs retire/drop_rows/record/doc_key/rows; crates/database/db/src/event/update_retention.rs drop_through",
        model_ref: "MC_ArrivalJournalRetention_Green.cfg / MC_ArrivalJournalRetention_Red_{OldKey,NewFormat,OldLookup,StaleWriter,StaleCut,Reset,NoTrim,Overshoot,NoFloor,CountOld}.cfg",
        tiers: &[Behavioral],
        bound_by: "tools/integration-test/tests/testo/subscription/delivery/arrivals.rs a_full_truncate_retires_arrivals_but_not_their_cursors, a_filtered_truncate_keeps_arrivals, a_delete_and_a_purge_keep_the_public_arrival; crates/database/db/tests/read/arrival_transactions.rs legacy_arrivals_survive_reopen_until_retired, retirement_and_append_validate_each_other, a_returning_doc_during_marking_keeps_its_ticket_across_the_cut, cleanup_stops_at_the_retired_head",
    },
    Property {
        family: "Commit-ordered document arrivals",
        name: "live_return_survives / full_cut_selection / fresh_crosses_cut / returning_switches / key_identity / partial_cut_lookup / first_no_pointer / partial_cut_replay / append_selected / publish_valid / retire_valid / record_valid / replay / retired_lookup / recreated / empty_page / page_window / cleanup_preserves_new",
        axis: Lean,
        anchor: "crates/database/db/src/event/arrivals.rs retire/drop_rows/record/doc_key/rows; crates/database/db/src/event/update_retention.rs drop_through",
        model_ref: "ArrivalJournalRetention (lake build)",
        tiers: &[Contract],
        bound_by: "crates/database/db/tests/read/arrival_transactions.rs legacy_arrivals_survive_reopen_until_retired, rollback_is_atomic_and_duplicate_arrivals_do_not_advance, cleanup_stops_at_the_retired_head; tools/integration-test/tests/testo/subscription/delivery/arrivals.rs a_full_truncate_retires_arrivals_but_not_their_cursors",
    },
];
