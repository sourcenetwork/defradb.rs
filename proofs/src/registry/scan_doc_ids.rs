use super::{Axis::*, Property, Tier::*};

pub(super) const CRATES: &str = "query";

const ANCHOR: &str = "crates/engine/query/src/plan/scan.rs with_doc_ids, init, next; \
    crates/engine/query/src/runner/plan.rs build_plan";
const BINDINGS: &str = "crates/engine/query/src/plan/scan.rs empty_ids_skip_preloaded_rows; \
    crates/engine/query/src/runner/query/simple.rs empty_ids_do_not_open_a_deleted_stream; \
    tools/integration-test/tests/testo/query/simple/doc_id_visibility.rs empty_ids_select_nothing, singletons_respect_deletion, omitted_and_null_ids_leave_visibility_unrestricted";

pub(super) const PROPERTIES: &[Property] = &[
    Property {
        family: "Scan document IDs",
        name: "NoEmptyStream / NoEmptyWalk / LiteralEmpty / VariableEmpty / EmptyReturnsNothing / OmittedRows / NullRows / OnlyRequested / LiveSingleton / DeletedSingleton / HideTombstones / AccurateMarkers — empty lists skip both sources and visible rows keep their IDs and deletion markers",
        axis: Tla,
        anchor: ANCHOR,
        model_ref: "MC_ScanDocIds_{Green,Red_DropEmpty,Red_DropVariable,Red_ReadEmpty,Red_WalkBuffer,Red_RestrictAbsent,Red_RestrictNull,Red_IgnoreIds,Red_StopSingleton,Red_HideDeleted,Red_ShowHidden,Red_LoseMarker,Red_MarkLive}.cfg",
        tiers: &[Behavioral],
        bound_by: BINDINGS,
    },
    Property {
        family: "Scan document IDs",
        name: "empty_stops / exact_filter / singleton_visible / unrestricted — stopping before either source for an empty ID list preserves the exact visibility and membership filter",
        axis: Lean,
        anchor: ANCHOR,
        model_ref: "ScanDocIds.empty_stops / exact_filter / singleton_visible / unrestricted",
        tiers: &[Contract],
        bound_by: BINDINGS,
    },
];
