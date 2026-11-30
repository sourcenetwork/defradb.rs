use super::{Axis::*, Property, Tier::*};

/// The crates this family's models cover.
pub(super) const CRATES: &str = "db-index (vector), schema, query";

pub(super) const PROPERTIES: &[Property] = &[
    Property {
        family: "Deferred vector pending limits",
        name: "INV_PendingBounded / INV_InlineNoPending / INV_RejectOnlyBounded / INV_SearchSeesLatest: a positive limit bounds pending documents, zero leaves none, no-limit never rejects, and searches see the latest committed vector",
        axis: Tla,
        anchor: "crates/database/db/src/index/vector/index/deferred.rs VectorIndex::pending_write; crates/database/db/src/index/vector/index.rs save, delete; crates/database/db/src/index/vector/pending/search.rs merge_pending; crates/database/db/src/index/vector/pending/drain.rs drain_vector_turn",
        model_ref: "MC_DeferredVectorPendingLimit_Green.cfg (GREEN) / MC_DeferredVectorPendingLimit_Red_IgnoreBound.cfg / MC_DeferredVectorPendingLimit_Red_ZeroDefers.cfg / MC_DeferredVectorPendingLimit_Red_NoLimitRejects.cfg (RED)",
        tiers: &[Contract],
        bound_by: "crates/database/db/src/index/vector/pending/backlog.rs reservations_bound_admission_and_return_on_commit_or_abort; crates/engine/datastore/tests/shared_views.rs a_discard_runs_every_abort_callback_even_with_a_view_still_open; crates/database/db/tests/vector/vector_deferred_pending.rs pending_limit_zero_updates_the_graph_inline, a_negative_pending_limit_defers_without_bound, a_positive_pending_limit_rejects_a_new_write_at_the_limit, a_positive_pending_limit_rejects_a_batch_at_the_limit; tools/integration-test/tests/testo/index/vector_deferred_pending.rs a_positive_pending_limit_rejects_the_next_document_retryably, a_negative_pending_limit_accepts_every_document",
    },
    Property {
        family: "Deferred vector pending limits",
        name: "negative_never_rejects / zero_inlines / positive_existing_defers / positive_new_rejects / positive_new_defers / maintenance_round_trips / deferred_object_requires_deferred: the three limit ranges and the maintenance-mode gate",
        axis: Lean,
        anchor: "crates/database/db/src/index/vector/index/deferred.rs VectorIndex::pending_write; crates/foundation/schema/src/vector_maintenance.rs DeferredVectorIndexConfig::is_no_limit, DeferredVectorIndexConfig::updates_inline, VectorIndexMaintenance::as_str, VectorIndexMaintenance::from_name; crates/foundation/schema/src/index.rs VectorIndexDescription::creation_errors",
        model_ref: "VectorPendingLimit (lake build)",
        tiers: &[Contract],
        bound_by: "crates/database/db/src/index/vector/pending/backlog.rs reservations_bound_admission_and_return_on_commit_or_abort; crates/database/db/tests/vector/vector_deferred_pending.rs pending_limit_zero_updates_the_graph_inline, a_negative_pending_limit_defers_without_bound, a_positive_pending_limit_rejects_a_new_write_at_the_limit, a_positive_pending_limit_rejects_a_batch_at_the_limit; crates/foundation/schema/tests/index_wire_shape.rs deferred_maintenance_and_pending_limit_round_trip_as_go_writes_them, deferred_parameters_require_deferred_maintenance; crates/engine/query/tests/vector_index_sdl.rs deferred_maintenance_reads_its_pending_limit, deferred_parameters_require_deferred_maintenance",
    },
];
