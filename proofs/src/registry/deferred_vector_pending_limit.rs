use super::{Axis::*, Property, Tier::*};

/// The crates this family's models cover.
pub(super) const CRATES: &str = "db-index (vector), schema, query";

pub(super) const PROPERTIES: &[Property] = &[
    Property {
        family: "Deferred vector pending limits",
        name: "INV_NoLeakedReservation / INV_CountIsStoredSet / INV_OvershootBounded / INV_ReplacementAdmitted / INV_ReplicationLands — a positive pendingLimit is read from the pending set the writing transaction sees, so a rolled-back statement, an abort or a crash leaves no count behind, the count is always the stored set, a replacement is never refused and never brings back a drained entry, a merge always lands, and the set passes the limit only by what local writers running at once added plus what peers sent",
        axis: Tla,
        anchor: "crates/database/db/src/index/vector/index/deferred.rs VectorIndex::landing, VectorIndex::stored_pending; crates/database/db/src/index/vector/pending/mod.rs count_pending_up_to, holds_pending, count_pending; crates/database/db/src/index/vector/index.rs save, delete; crates/database/db/src/index/manager/mod.rs IndexManager::for_replicated_writes; crates/database/db/src/index/listing.rs report_pending",
        model_ref: "MC_DeferredVectorPendingLimit_{Green,Green_OneWriter}.cfg (GREEN) / MC_DeferredVectorPendingLimit_Red_{ExternalLeak,ExternalInFlight,Unguarded,RefuseReplacement,StaleReplacement,RefuseMerges}.cfg (RED)",
        tiers: &[Contract],
        bound_by: "crates/database/db/tests/index/deferred_vector_limit.rs a_positive_pending_limit_refuses_a_new_document_until_the_drain_makes_room, a_batch_past_the_limit_is_refused_whole, a_rolled_back_statement_leaves_the_count_unchanged, an_abort_and_a_reopen_leave_no_count, concurrent_writers_overshoot_by_what_they_add_and_no_further, admission_adds_no_conflict, a_pending_document_is_replaced_at_the_limit, a_replacement_from_a_stale_snapshot_conflicts_with_the_drain; crates/database/db/tests/merge/deferred_vector_limit.rs a_replicated_create_and_update_land_at_the_limit; tools/integration-test/tests/testo/index/vector_deferred_pending.rs a_positive_pending_limit_refuses_a_new_document_until_the_drain_makes_room, a_refused_statement_and_a_discard_leave_no_count; tools/integration-test/tests/testo/net/vector_pending_limit.rs a_replicated_document_lands_on_a_receiver_at_its_pending_limit",
    },
    Property {
        family: "Deferred vector pending limits",
        name: "negative_never_refuses / zero_inlines / replacement_defers / fresh_at_limit_refused / fresh_below_limit_defers / capped_count_decides_the_same / rollback_restores_the_count / abort_leaves_no_count / external_rollback_leaks / replicated_never_refused / local_write_unchanged / merge_held_to_limit_is_refused / maintenance_round_trips / empty_name_is_sync / deferred_object_requires_deferred — the three limit ranges, a scan that stops at the limit, no count left by undone work, replicated writes past the limit, and the maintenance-mode gate",
        axis: Lean,
        anchor: "crates/foundation/schema/src/vector_pending_limit.rs DeferredVectorIndexConfig::limit; crates/database/db/src/index/vector/index/deferred.rs VectorIndex::landing; crates/database/db/src/index/vector/pending/mod.rs count_pending_up_to, holds_pending; crates/database/db/src/index/manager/mod.rs IndexManager::for_replicated_writes; crates/foundation/schema/src/vector_maintenance.rs VectorIndexMaintenance::as_str, VectorIndexMaintenance::from_name; crates/foundation/schema/src/index.rs VectorIndexDescription::creation_errors",
        model_ref: "VectorPendingLimit (lake build)",
        tiers: &[Contract],
        bound_by: "crates/database/db/tests/index/deferred_vector_limit.rs a_zero_pending_limit_updates_the_graph_inline, a_negative_pending_limit_defers_past_gos_fixed_limit, a_pending_document_is_replaced_at_the_limit, a_rolled_back_statement_leaves_the_count_unchanged, deleting_a_document_without_a_vector_takes_no_room, deleting_a_document_whose_vector_is_not_indexed_takes_no_room; crates/database/db/tests/merge/deferred_vector_limit.rs a_replicated_create_and_update_land_at_the_limit; crates/foundation/schema/tests/integration/index_wire_shape.rs a_pending_limit_selects_one_of_three_behaviours, a_pending_limit_round_trips_and_is_omitted_when_unset, deferred_parameters_require_deferred_maintenance, maintenance_round_trips_as_go_writes_it; crates/engine/query/tests/integration/vector_index_sdl.rs deferred_maintenance_reads_its_pending_limit, deferred_parameters_require_deferred_maintenance, deferred_pending_limit_must_be_present_and_integral",
    },
];
