use super::{Axis::*, Property, Tier::*};

/// The crates this family's models cover.
pub(super) const CRATES: &str = "query, db";

pub(super) const PROPERTIES: &[Property] = &[
    Property {
        family: "Explain prediction",
        name: "ExplainPrediction rows_are_not_executed / rows_are_bounded — prediction builds a plan and reports capped scan costs without running it",
        axis: Tla,
        anchor: "crates/engine/query/src/runner/explain/predict.rs predict_query_with_vars, predict_index_scan, predict_collection_scan; crates/engine/query/src/runner/explain/mod.rs explain_query_with_identity_and_vars",
        model_ref: "MC_ExplainPrediction_{Green_Index,Green_Scan,Red_Executes,Red_Unbounded}.cfg",
        tiers: &[Boundary],
        bound_by: "tools/integration-test/tests/testo/explain/predict/basic.rs plain_scan_predicts_rows_and_field_fetches; tools/integration-test/tests/testo/explain/predict/indexed.rs indexed_filter_predicts_index_use; tools/integration-test/tests/testo/explain/predict/mutation.rs mutation_is_not_applied",
    },
    Property {
        family: "Explain prediction",
        name: "ExplainPrediction.rows_bounded / doc_fetches_match_rows / rows_covered_by_field_fetches / scan_uses_plan_rows / index_uses_index_rows",
        axis: Lean,
        anchor: "crates/engine/query/src/runner/explain/predict.rs predict_index_scan, predict_collection_scan, point_prediction, stored_field_count",
        model_ref: "ExplainPrediction (lake build)",
        tiers: &[Contract],
        bound_by: "tools/integration-test/tests/testo/explain/predict/basic.rs plain_scan_predicts_rows_and_field_fetches; tools/integration-test/tests/testo/explain/predict/indexed.rs indexed_filter_predicts_index_use; tools/integration-test/tests/testo/explain/predict/doc_id.rs doc_id_lookup_predicts_point_fetches",
    },
];
