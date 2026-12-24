use super::{Axis::*, Property, Tier::*};

/// The crates this family's models cover.
pub(super) const CRATES: &str = "db-merge, crdt, db";

pub(super) const PROPERTIES: &[Property] = &[
    Property {
        // `partition::convergence_delete_update_race_preserves_tombstone`
        // partitions a replicated doc, deletes on one side, updates a mutable field
        // on the other, then heals and asserts the merged materialized view stays
        // tombstoned on both replicas. The TLA red leg captures the bad policy:
        // committing an active update from a stale whole-document snapshot clears
        // the delete marker.
        family: "Document materialization status convergence",
        name: "INV_DeletedMarkerAbsorbs — active rematerialization never clears a tombstone",
        axis: Tla,
        anchor: "crates/database/db/src/merge/merge_handler/composite_persist.rs handle_deletion / persist_merged_document_unjudged; crates/foundation/defra-core/src/block_delta.rs CompositeDeltaPayload status",
        model_ref: "MC_DocumentMaterialization_Green.cfg; DefraConvergence.DocumentMaterialization.delete_active_age_converge / MC_DocumentMaterialization_Red_Overwrite.cfg",
        tiers: &[Behavioral],
        bound_by: "tools/integration-test/tests/testo/net/simple/peer/with_delete.rs p2_p_with_single_document_concurrent_delete_and_update",
    },
    Property {
        // reseed_from_document re-seeds an LWW register from the headstore and
        // the stored document, which are the committed state only while every
        // stored data block counts; under a judged policy with void data,
        // settle rebuilds from the counting blocks instead. That the rebuilt
        // state is a function of the counting set has no model.
        family: "Document materialization status convergence",
        name: "reconciled_merge_ge_committed / unreconciled_merge_can_clobber / ordinary_merge_only_when_all_count / uncounted_data_rebuilds / void_head_priority_breaks_reseed",
        axis: Lean,
        anchor: "crates/database/db/src/merge/merge_handler/field_state.rs reseed_from_document; crates/database/db/src/access/documents/settle.rs settle, uncounted_data",
        model_ref: "DefraConvergence.PriorityReconcile (lake build)",
        tiers: &[Boundary],
        bound_by: "",
    },
    Property {
        // A tagged field (JSON) stores the operations that made it beside its
        // value, and an ordinary put keeps the stored ones. A rebuild stores the
        // replay of the counting blocks whole, so a void block's operation does
        // not survive it.
        family: "Document materialization status convergence",
        name: "rebuilt_tagged_is_the_replay / void_operation_gone_after_rebuild / ordinary_put_keeps_a_void_operation",
        axis: Lean,
        anchor: "crates/database/db/src/collection/value.rs put_replayed_value, tagged_put; crates/database/db/src/access/documents/rebuild.rs rebuild",
        model_ref: "DefraConvergence.PriorityReconcile (lake build)",
        tiers: &[Behavioral],
        bound_by: "tools/integration-test/tests/testo/acp/dac/p2p/rollback.rs a_revoked_writers_void_writes_leave_every_field_kind_as_it_was",
    },
];
