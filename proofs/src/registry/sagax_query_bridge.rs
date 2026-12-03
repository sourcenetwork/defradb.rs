use super::{Axis::*, Property, Tier::*};

pub(super) const CRATES: &str = "db, query";

pub(super) const PROPERTIES: &[Property] = &[
    Property {
        family: "Sagax query bridge",
        name: "INV_BoundedPage",
        axis: Tla,
        anchor: "crates/engine/query/src/fetcher.rs RawDocStream; crates/engine/query/src/sagax_bridge/exec.rs run_prepared_stream; crates/database/db/src/read/sagax_raw.rs RawCollectionStream, RawIndexStream",
        model_ref: "MC_SagaxRawStream_{Green,Red_UnboundedPage}.cfg",
        tiers: &[Behavioral],
        bound_by: "crates/database/db/tests/sagax_parity.rs sagax_streaming_multi_page_collection_and_index, sagax_pinc_disseminator_event_queue_is_bounded",
    },
    Property {
        family: "Sagax query bridge",
        name: "INV_SingleSnapshot",
        axis: Tla,
        anchor: "crates/database/db/src/read/sagax_raw.rs AutoCommitRawStream; crates/engine/query/src/sagax_bridge/exec.rs execute_lowered",
        model_ref: "MC_SagaxRawStream_{Green,Red_SplitSnapshot}.cfg",
        tiers: &[Behavioral],
        bound_by: "crates/database/db/tests/sagax_parity.rs sagax_streaming_multi_page_collection_and_index",
    },
    Property {
        family: "Sagax query bridge",
        name: "INV_ExplicitDeletedFlag",
        axis: Tla,
        anchor: "crates/engine/query/src/fetcher.rs RawDocEntry; crates/engine/query/src/sagax_bridge/exec.rs step_run_with_page",
        model_ref: "MC_SagaxRawStream_{Green,Red_LiveMarkedDeleted}.cfg",
        tiers: &[Behavioral],
        bound_by: "crates/database/db/tests/sagax_parity.rs sagax_show_deleted_preserves_live_and_deleted_flags",
    },
    Property {
        family: "Sagax query bridge",
        name: "live_doc_never_marked_deleted_without_doc_id",
        axis: Lean,
        anchor: "crates/engine/query/src/fetcher.rs RawDocEntry",
        model_ref: "SagaxBridgeLowering (lake build)",
        tiers: &[Contract],
        bound_by: "crates/database/db/tests/sagax_parity.rs sagax_show_deleted_preserves_live_and_deleted_flags",
    },
    Property {
        family: "Sagax query bridge",
        name: "multi_op_never_aliases_cache",
        axis: Lean,
        anchor: "crates/engine/query/src/runner/executor.rs QueryRunner::run_prepared; crates/engine/query/src/sagax_bridge/mod.rs SagaxRuntime",
        model_ref: "SagaxBridgeLowering (lake build)",
        tiers: &[Contract],
        bound_by: "crates/database/db/tests/sagax_parity.rs sagax_multi_operation_graphql_cache_respects_operation_name",
    },
    Property {
        family: "Sagax query bridge",
        name: "pinc_queue_preserves_bounds",
        axis: Lean,
        anchor: "crates/engine/query/src/sagax_bridge/mod.rs PincPlanDisseminator",
        model_ref: "SagaxBridgeLowering (lake build)",
        tiers: &[Contract],
        bound_by: "crates/database/db/tests/sagax_parity.rs sagax_pinc_disseminator_event_queue_is_bounded",
    },
];
