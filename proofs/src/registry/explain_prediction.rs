use super::{Axis::*, Property, Tier::*};

/// The crates this family's models cover.
pub(super) const CRATES: &str = "query, db";

pub(super) const PROPERTIES: &[Property] = &[
    Property {
        family: "Explain prediction",
        name: "ExplainPrediction INV_ScanBounded / INV_SourceMatches / INV_BoundedFlag — each scan reports the capped count of the source the planner reads, the request sums its scans, and bounded says whether a scan reached the cap",
        axis: Tla,
        anchor: "crates/engine/query/src/runner/explain/predict.rs predict_query_with_vars, predict_scan, reads_collection_state, predict_index_scan, point_prediction, Prediction::merge; crates/engine/query/src/planner/builder/index_methods.rs select_index",
        model_ref: "MC_ExplainPrediction_{Green,Green_Edges,Red_Unbounded,Red_WrongSource,Red_TotalFlag,Red_CidKind,Red_PointEdge,Red_Budget}.cfg",
        tiers: &[Boundary],
        bound_by: "tools/integration-test/tests/testo/explain/predict/reads.rs scans_stop_at_the_probe_cap_and_add_up; tools/integration-test/tests/testo/explain/predict/indexed.rs indexed_filter_predicts_index_use; tools/integration-test/tests/testo/explain/predict/mutation.rs mutation_is_not_applied; tools/integration-test/tests/testo/explain/predict/reads.rs a_branchable_document_cid_predicts_one_read",
    },
    Property {
        family: "Explain prediction",
        name: "ExplainPrediction.rows_bounded / doc_fetches_match_rows / rows_covered_by_field_fetches / scan_uses_plan_rows / index_uses_index_rows",
        axis: Lean,
        anchor: "crates/engine/query/src/runner/explain/predict.rs Prediction::scan, predict_scan, predict_index_scan, point_prediction, stored_field_count",
        model_ref: "ExplainPrediction (lake build)",
        tiers: &[Contract],
        bound_by: "tools/integration-test/tests/testo/explain/predict/basic.rs plain_scan_predicts_rows_and_field_fetches; tools/integration-test/tests/testo/explain/predict/indexed.rs indexed_filter_predicts_index_use; tools/integration-test/tests/testo/explain/predict/doc_id.rs doc_id_lookup_predicts_point_fetches",
    },
];
