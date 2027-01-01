use super::{Axis::*, Property, Tier::*};

/// The crates this family's models cover.
pub(super) const CRATES: &str = "query (plan, planner)";

pub(super) const PROPERTIES: &[Property] = &[Property {
    // A join that drains its parent for parent IDs marks the parent scan, so the
    // scan reads the collection directly while the read check above the join has
    // not run. The marker counts running drains: an inner drain cannot clear an
    // outer one, and a drain that finishes, fails or is cancelled takes down
    // only its own count. The `boolMarker` configuration is the old single flag.
    family: "Parent drain marker",
    name: "NoRoutedReadDuringDrain / NoMarkerLeak / MarkerCountsLiveDrains: a routed scan never opens its index while a join is draining it, and no drain marker outlives the drains, however each ended",
    axis: Tla,
    anchor: "crates/engine/query/src/plan/scan.rs ScanNode::set_parent_drain, ScanNode::drain_disables_route; crates/engine/query/src/plan/type_join/type_join_many/node.rs TypeJoinMany::collect_parent_doc_ids, ParentDrain",
    model_ref: "ParentDrainMarker_Green.cfg / ParentDrainMarker_Red_{BoolMarker,NoGuardOnError,NoGuardOnCancel}.cfg",
    tiers: &[Behavioral],
    bound_by: "tools/integration-test/tests/testo/acp/dac/similarity_routes.rs a_protected_root_join_drains_without_waiting_on_a_hidden_page; crates/engine/query/src/plan/type_join/type_join_many/plan_node_tests.rs a_nested_join_drain_keeps_the_marker_set_for_the_outer_drain, a_failed_parent_drain_closes_the_parent_and_clears_the_marker, a_cancelled_parent_drain_clears_the_marker; crates/engine/query/tests/integration/scan_vector_widening.rs a_nested_parent_drain_keeps_the_scan_off_the_index_until_the_outer_drain_ends, a_parent_drain_reads_the_collection_without_touching_the_index",
}];
